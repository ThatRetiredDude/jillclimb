//! `FlattenIntoArray`. A suspended traversal retains each parent
//! source, captured length and next position in the native frame window.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const WIDTH: usize = 3;
const TYPE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Flat,
    FlatMap,
}

/// Only a guest call or a checked growth of the work window suspends
/// the traversal. All state survives by value.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Method, Value, jillclimb_array_length::Resume),
    Depth(Input, jillclimb_primitive::Resume),
    Species(Source, Traversal, jillclimb_array_species::Resume),
    Walk(Walk, Pending),
}

#[derive(Clone, Copy, Debug)]
enum Traversal {
    Flat(usize),
    Map(ObjectId, Value),
}

impl Traversal {
    const fn depth(self) -> usize {
        match self {
            Self::Flat(depth) => depth,
            Self::Map(..) => 1,
        }
    }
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
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Step::Run(
                step.map_resume(|r| Resume(Phase::Depth(self, r))),
            ));
        };
        let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
            return Ok(TYPE_ERROR);
        };
        // Positive infinity and larger finite depths saturate beyond
        // the number of parent triples a 64-bit work window can hold.
        let depth = usize::try_from(to_integer_saturating(n)).unwrap_or(0);
        pin!(self.create(host, budget, heap, Traversal::Flat(depth))).await
    }

    async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        traversal: Traversal,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (object, step) = if let Value::Object(object) = self.receiver {
            let step = pin!(jillclimb_array_species::begin(
                host, budget, heap, object, 0
            ))
            .await?;
            (object, step)
        } else if self.length.get() == 0 {
            let result = pin!(jillclimb_array_species::array_create(
                host, budget, heap, 0, None
            ))
            .await?;
            return Ok(Step::Run(CallStep::Complete(result)));
        } else {
            pin!(heap.reserve(host, budget, 2, 0)).await?;
            let mut batch = heap.batch();
            let (object, target) =
                jillclimb_array_species::boxed_in(host, budget, &mut batch, self.receiver, 0)?;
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
        pin!(constructed(host, budget, heap, source, traversal, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Walk {
    source: Source,
    target: ObjectId,
    output: usize,
    traversal: Traversal,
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

    fn pop<E>(&mut self, registers: &mut [Value]) -> Result<(), Fault<E>> {
        self.level = self.level.checked_sub(1).ok_or(Fault::InvalidState)?;
        let (parents, _) = registers.as_chunks_mut::<WIDTH>();
        let parent = parents.get_mut(self.level).ok_or(Fault::Capacity)?;
        self.source = Source::decode(parent)?;
        *parent = [Value::Undefined; WIDTH];
        Ok(())
    }

    fn descend<E>(
        &mut self,
        registers: &mut [Value],
        object: ObjectId,
        length: Length,
    ) -> Result<Action, Fault<E>> {
        if length.get() == 0 {
            return Ok(Action::Read(None));
        }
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
            return Ok(Action::Yield(Step::Prepare {
                slots,
                resume: Resume(Phase::Walk(*self, Pending::Grow(child))),
            }));
        }
        self.push(registers, child)?;
        Ok(Action::Read(None))
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        mut action: Action,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            action = match action {
                Action::Read(returned) => {
                    if self.source.index == self.source.length.get() {
                        if self.level == 0 {
                            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Return(
                                Value::Object(self.target),
                            ))));
                        }
                        self.pop(registers)?;
                        heap.check_value(Value::Object(self.source.object))?;
                        Action::Read(None)
                    } else {
                        pin!(self.read(host, budget, heap, returned)).await?
                    }
                }
                Action::Element(value) => pin!(self.element(host, budget, heap, value)).await?,
                Action::Child(object, returned) => {
                    pin!(self.child(host, budget, heap, registers, object, returned)).await?
                }
                Action::Yield(step) => return Ok(step),
            };
        }
    }

    async fn read<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        returned: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Source { object, index, .. } = self.source;
        let step = if let Some((next, value)) = returned {
            pin!(next.resume(host, budget, heap, object, index, value)).await?
        } else {
            pin!(jillclimb_array_read::begin(
                host,
                budget,
                heap,
                object,
                index,
                jillclimb_array_read::Mode::Sparse
            ))
            .await?
        };
        if let jillclimb_array_read::Step::Invoke(step) = step {
            return Ok(Action::Yield(Step::Run(
                step.map_resume(|r| Resume(Phase::Walk(*self, Pending::Read(r)))),
            )));
        }
        self.source.index = index.checked_add(1).ok_or(Fault::Overflow)?;
        let jillclimb_array_read::Step::Value(value) = step else {
            return Ok(Action::Read(None));
        };
        if self.level == 0
            && let Traversal::Map(callee, receiver) = self.traversal
        {
            let i = Length::new(index).ok_or(Fault::InvalidState)?;
            return Ok(Action::Yield(Step::Run(CallStep::Call {
                callee,
                receiver,
                args: Arguments::Three([value, Value::Number(i.number()), Value::Object(object)]),
                resume: Resume(Phase::Walk(*self, Pending::Mapper)),
            })));
        }
        Ok(Action::Element(value))
    }

    async fn element<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // IsArray can throw for a revoked proxy, so never check a
        // leaf or check a value before mapping it.
        if self.level < self.traversal.depth()
            && let Value::Object(object) = value
        {
            let Some(flatten) = jillclimb_array_like::is_array(host, budget, heap, value)? else {
                return Ok(Action::Yield(TYPE_ERROR));
            };
            if flatten {
                return Ok(Action::Child(object, None));
            }
        }
        if self.output >= Length::MAX.get() {
            return Ok(Action::Yield(TYPE_ERROR));
        }
        let step = pin!(jillclimb_array_write::begin(
            host,
            budget,
            heap,
            self.target,
            self.output,
            jillclimb_array_write::Action::Define(value)
        ))
        .await?;
        self.output = self.output.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(if let Some(step) = step {
            Action::Yield(Step::Run(
                step.map_resume(|r| Resume(Phase::Walk(*self, Pending::Write(r)))),
            ))
        } else {
            Action::Read(None)
        })
    }

    async fn child<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        object: ObjectId,
        returned: Option<(jillclimb_array_length::Resume, Value)>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = if let Some((next, value)) = returned {
            pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            pin!(jillclimb_array_length::begin(host, budget, heap, object)).await?
        };
        match step {
            jillclimb_array_length::Step::Invoke(step) => {
                Ok(Action::Yield(Step::Run(step.map_resume(|r| {
                    Resume(Phase::Walk(*self, Pending::Child(object, r)))
                }))))
            }
            jillclimb_array_length::Step::Length(length) => self.descend(registers, object, length),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Read(jillclimb_array_read::Resume),
    Mapper,
    Child(ObjectId, jillclimb_array_length::Resume),
    Write(jillclimb_array_write::Resume),
    Grow(Source),
}

enum Action {
    Yield(Step),
    Read(Option<(jillclimb_array_read::Resume, Value)>),
    Element(Value),
    Child(ObjectId, Option<(jillclimb_array_length::Resume, Value)>),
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
        if let [
            Value::Object(object),
            Value::Number(length),
            Value::Number(index),
        ] = *slots
            && let Some(length) = Length::from_exact(length)
            && let Some(index) = Length::from_exact(index)
            && index.get() > 0
            && index.get() <= length.get()
        {
            return Ok(Self {
                object,
                length,
                index: index.get(),
            });
        }
        Err(Fault::InvalidState)
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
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
    let step = pin!(jillclimb_array_length::of(host, budget, heap, &mut object)).await?;
    pin!(length(
        host,
        budget,
        heap,
        method,
        object.value(),
        call,
        step
    ))
    .await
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
        Phase::Walk(walk, _) => walk.slots,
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
    let (mut walk, pending) = match resume.0 {
        Phase::Length(method, object, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(length(host, budget, heap, method, object, call, step)).await;
        }
        Phase::Depth(input, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(input.depth(host, budget, heap, step)).await;
        }
        Phase::Species(source, traversal, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(constructed(host, budget, heap, source, traversal, step)).await;
        }
        Phase::Walk(walk, pending) => (walk, pending),
    };
    let action = match pending {
        Pending::Read(next) => Action::Read(Some((next, value))),
        Pending::Mapper => Action::Element(value),
        Pending::Child(object, next) => Action::Child(object, Some((next, value))),
        Pending::Write(next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            Action::Read(None)
        }
        Pending::Grow(child) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            walk.push(registers, child)?;
            Action::Read(None)
        }
    };
    pin!(walk.run(host, budget, heap, registers, action)).await
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    receiver: Value,
    call: Call<'_>,
    step: jillclimb_array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        jillclimb_array_length::Step::Length(n) => n,
        jillclimb_array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|r| Resume(Phase::Length(method, receiver, r))),
            ));
        }
    };
    let input = Input { receiver, length };
    let arg = call.arg(0);
    if let Method::FlatMap = method {
        let Value::Object(callee) = arg else {
            return Ok(TYPE_ERROR);
        };
        if !heap.kind(callee)?.is_callable() {
            return Ok(TYPE_ERROR);
        }
        let traversal = Traversal::Map(callee, call.arg(1));
        return pin!(input.create(host, budget, heap, traversal)).await;
    }
    let step = if matches!(arg, Value::Undefined) {
        CallStep::Complete(BuiltinStep::Return(Value::Number(1.0)))
    } else {
        pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            arg,
            Hint::Number
        ))
        .await?
    };
    pin!(input.depth(host, budget, heap, step)).await
}

async fn constructed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: Source,
    traversal: Traversal,
    step: CallStep<jillclimb_array_species::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(result)) = step else {
        return Ok(Step::Run(
            step.map_resume(|r| Resume(Phase::Species(source, traversal, r))),
        ));
    };
    let Value::Object(target) = result else {
        return Err(Fault::InvalidState);
    };
    let walk = Walk {
        source,
        target,
        output: 0,
        traversal,
        level: 0,
        slots: 0,
    };
    pin!(walk.run(host, budget, heap, &mut [], Action::Read(None))).await
}
