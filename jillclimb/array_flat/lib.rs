//! Array.prototype.flat. A suspended traversal retains each parent
//! source, captured length and next position in the native frame window.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use binary::to_integer_saturating;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use heap::{Heap, HeapHost, ObjectKind};
use length::Length;
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const WIDTH: usize = 3;
const TYPE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

type Step = WorkStep<Resume>;

/// Only a guest call or a checked growth of the work window suspends
/// the traversal. All state survives by value.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Value, array_length::Resume),
    Depth(Input, primitive::Resume),
    Species(Source, usize, array_species::Resume),
    Get(Walk),
    Grow(Walk, Source),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    receiver: Value,
    length: Length,
}

impl Input {
    async fn depth<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Step::Run(
                step.map_resume(|r| Resume(Phase::Depth(self, r))),
            ));
        };
        let Some(n) = coerce::to_number(host, budget, heap, value)? else {
            return Ok(TYPE_ERROR);
        };
        // Positive infinity and larger finite depths saturate beyond
        // the number of parent triples a 64-bit work window can hold.
        let depth = usize::try_from(to_integer_saturating(n)).unwrap_or(0);
        let (object, step) = if let Value::Object(object) = self.receiver {
            let step = pin!(array_species::begin(host, budget, heap, object, 0)).await?;
            (object, step)
        } else if self.length.get() == 0 {
            let result = pin!(array_species::array_create(host, budget, heap, 0, None)).await?;
            return Ok(Step::Run(CallStep::Complete(result)));
        } else {
            pin!(heap.reserve(host, budget, 2, 0)).await?;
            let mut batch = heap.batch();
            let (object, target) =
                array_species::boxed_in(host, budget, &mut batch, self.receiver, 0)?;
            budget.check(host)?;
            batch.commit();
            (
                object,
                CallStep::Complete(BuiltinStep::Return(Value::Object(target))),
            )
        };
        let source = Source {
            object,
            length: self.length,
            index: 0,
        };
        pin!(constructed(host, budget, heap, source, depth, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Walk {
    source: Source,
    target: ObjectId,
    output: usize,
    depth: usize,
    level: usize,
    slots: usize,
}

impl Walk {
    fn push<E>(&mut self, registers: &mut [Value], child: Source) -> Result<(), Fault<E>> {
        let (parents, _) = registers.as_chunks_mut::<WIDTH>();
        let parent = parents.get_mut(self.level).ok_or(Fault::Capacity)?;
        *parent = self.source.encode()?;
        self.level = self.level.checked_add(1).ok_or(Fault::Overflow)?;
        self.source = child;
        Ok(())
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        mut item: Option<Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let Source {
                object,
                length,
                index,
            } = self.source;
            if index == length.get() {
                if self.level == 0 {
                    return Ok(Step::Run(CallStep::Complete(BuiltinStep::Return(
                        Value::Object(self.target),
                    ))));
                }
                self.level = self.level.checked_sub(1).ok_or(Fault::InvalidState)?;
                let (parents, _) = registers.as_chunks_mut::<WIDTH>();
                let parent = parents.get_mut(self.level).ok_or(Fault::Capacity)?;
                self.source = Source::decode(parent)?;
                heap.check_value(Value::Object(self.source.object))?;
                *parent = [Value::Undefined; WIDTH];
                continue;
            }
            let value = if let Some(value) = item.take() {
                Some(value)
            } else {
                match access::indexed(host, budget, heap, object, index)? {
                    Some(Get::Getter(callee)) => {
                        return Ok(Step::Run(CallStep::Call {
                            callee,
                            receiver: Value::Object(object),
                            args: Arguments::None,
                            resume: Resume(Phase::Get(self)),
                        }));
                    }
                    Some(Get::Value(value)) => Some(value),
                    None => None,
                }
            };
            self.source.index = index.checked_add(1).ok_or(Fault::Overflow)?;
            let Some(value) = value else { continue };
            if self.level < self.depth
                && let Value::Object(object) = value
                && let ObjectKind::Array { length, .. } = heap.kind(object)?
            {
                if length == 0 {
                    continue;
                }
                let length = Length::from_number(f64::from(length));
                let child = Source {
                    object,
                    length,
                    index: 0,
                };
                let slots = self
                    .level
                    .checked_add(1)
                    .and_then(|n| n.checked_mul(WIDTH))
                    .ok_or(Fault::Overflow)?;
                if slots > self.slots {
                    self.slots = slots;
                    return Ok(Step::Prepare {
                        slots,
                        resume: Resume(Phase::Grow(self, child)),
                    });
                }
                self.push(registers, child)?;
            } else {
                if self.output >= Length::MAX.get()
                    || !pin!(array_write::define(
                        host,
                        budget,
                        heap,
                        self.target,
                        self.output,
                        value
                    ))
                    .await?
                {
                    return Ok(TYPE_ERROR);
                }
                self.output = self.output.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
    }
}

/// A parent cursor can contain a generic receiver's full safe-integer
/// extent, even after earlier getters have shortened the source.
#[derive(Clone, Copy, Debug)]
struct Source {
    object: ObjectId,
    length: Length,
    index: usize,
}

impl Source {
    fn encode<E>(self) -> Result<[Value; WIDTH], Fault<E>> {
        let index = Length::new(self.index).ok_or(Fault::InvalidState)?;
        Ok([
            Value::Object(self.object),
            Value::Number(self.length.number()),
            Value::Number(index.number()),
        ])
    }

    fn decode<E>(slots: &[Value; WIDTH]) -> Result<Self, Fault<E>> {
        let [
            Value::Object(object),
            Value::Number(length),
            Value::Number(index),
        ] = *slots
        else {
            return Err(Fault::InvalidState);
        };
        let pos = Length::from_number(index);
        let source = Self {
            object,
            length: Length::from_number(length),
            index: pos.get(),
        };
        if source.index > source.length.get()
            || source.index == 0
            || source.length.number().to_bits() != length.to_bits()
            || pos.number().to_bits() != index.to_bits()
        {
            return Err(Fault::InvalidState);
        }
        Ok(source)
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let Some(mut object) = Receiver::new(call.receiver) else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(array_length::of(host, budget, heap, &mut object)).await?;
    pin!(length(host, budget, heap, object.value(), call, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let slots = match resume.0 {
        Phase::Get(walk) | Phase::Grow(walk, _) => walk.slots,
        Phase::Length(..) | Phase::Depth(..) | Phase::Species(..) => 0,
    };
    if registers.len() != slots {
        return Err(Fault::Capacity);
    }
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    heap.check_value(value)?;
    let (walk, returned) = match resume.0 {
        Phase::Length(object, next) => {
            let step = pin!(array_length::resume(host, budget, heap, next, Ok(value))).await?;
            return pin!(length(host, budget, heap, object, call, step)).await;
        }
        Phase::Depth(input, next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            return pin!(input.depth(host, budget, heap, step)).await;
        }
        Phase::Species(source, depth, next) => {
            let step = pin!(array_species::resume(host, budget, heap, next, Ok(value))).await?;
            return pin!(constructed(host, budget, heap, source, depth, step)).await;
        }
        Phase::Get(walk) => (walk, Some(value)),
        Phase::Grow(mut walk, child) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            walk.push(registers, child)?;
            (walk, None)
        }
    };
    pin!(walk.run(host, budget, heap, registers, returned)).await
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    call: Call<'_>,
    step: array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        array_length::Step::Length(n) => n,
        array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|r| Resume(Phase::Length(receiver, r))),
            ));
        }
    };
    let input = Input { receiver, length };
    let arg = call.arg(0);
    let step = if matches!(arg, Value::Undefined) {
        CallStep::Complete(BuiltinStep::Return(Value::Number(1.0)))
    } else {
        pin!(primitive::begin(host, budget, heap, arg, Hint::Number)).await?
    };
    pin!(input.depth(host, budget, heap, step)).await
}

async fn constructed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: Source,
    depth: usize,
    step: CallStep<array_species::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(result)) = step else {
        return Ok(Step::Run(
            step.map_resume(|r| Resume(Phase::Species(source, depth, r))),
        ));
    };
    let Value::Object(target) = result else {
        return Err(Fault::InvalidState);
    };
    let walk = Walk {
        source,
        target,
        output: 0,
        depth,
        level: 0,
        slots: 0,
    };
    pin!(walk.run(host, budget, heap, &mut [], None)).await
}
