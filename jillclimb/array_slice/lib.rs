//! ECMA-262 Array.prototype.slice. Bounds are fixed before species creation.
//! Read each source property at its turn, preserving absent properties.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use array_write::Set;
use binary::to_integer_saturating;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use length::Length;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(ObjectId, array_length::Resume),
    Bound(Bounds, primitive::Resume),
    Species(Slice, array_species::Resume),
    Getter(Copying),
    Setter(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    source: ObjectId,
    length: Length,
    start: Option<usize>,
}

impl Bounds {
    async fn convert<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        mut step: CallStep<primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (start, end) = loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(Phase::Bound(self, r))));
            };
            let Some(n) = coerce::to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            let index = self.length.clamped_index(to_integer_saturating(n));
            if let Some(start) = self.start {
                break (start, index);
            }
            let end = call.arg(1);
            if matches!(end, Value::Undefined) {
                break (index, self.length.get());
            }
            self.start = Some(index);
            step = pin!(primitive::begin(host, budget, heap, end, Hint::Number)).await?;
        };
        let count = Length::new(end.saturating_sub(start)).ok_or(Fault::Overflow)?;
        let slice = Slice {
            source: self.source,
            start,
            count,
        };
        let step = pin!(array_species::begin(
            host,
            budget,
            heap,
            self.source,
            count.get()
        ))
        .await?;
        pin!(slice.constructed(host, budget, heap, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Slice {
    source: ObjectId,
    start: usize,
    count: Length,
}

impl Slice {
    async fn constructed<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<array_species::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|r| Resume(Phase::Species(self, r))));
        };
        let Value::Object(target) = value else {
            return Err(Fault::InvalidState);
        };
        let copy = Copying {
            slice: self,
            target,
            index: 0,
        };
        pin!(copy.copy(host, budget, heap, None)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Copying {
    slice: Slice,
    target: ObjectId,
    index: usize,
}

impl Copying {
    async fn copy<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut returned: Option<Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Slice {
            source,
            start,
            count,
        } = self.slice;
        while self.index < count.get() {
            budget.charge(host, Resource::Fuel, 1)?;
            let value = if let Some(value) = returned.take() {
                Some(value)
            } else {
                let index = start.checked_add(self.index).ok_or(Fault::Overflow)?;
                match access::indexed(host, budget, heap, source, index)? {
                    Some(Get::Getter(callee)) => {
                        return Ok(Step::Call {
                            callee,
                            receiver: Value::Object(source),
                            args: Arguments::None,
                            resume: Resume(Phase::Getter(self)),
                        });
                    }
                    Some(Get::Value(value)) => Some(value),
                    None => None,
                }
            };
            if let Some(value) = value
                && !pin!(array_write::define(
                    host,
                    budget,
                    heap,
                    self.target,
                    self.index,
                    value
                ))
                .await?
            {
                return Ok(TYPE_ERROR);
            }
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let write = pin!(array_write::set_length(
            host,
            budget,
            heap,
            self.target,
            count
        ))
        .await?;
        Ok(match write {
            Set::Written => Step::Complete(BuiltinStep::Return(Value::Object(self.target))),
            Set::Error(error) => Step::Complete(BuiltinStep::Error(error)),
            Set::Setter(callee) => Step::Call {
                callee,
                receiver: Value::Object(self.target),
                args: Arguments::One(Value::Number(count.number())),
                resume: Resume(Phase::Setter(self.target)),
            },
        })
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
    let Some(object) = pin!(to_object::to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(array_length::begin(host, budget, heap, object)).await?;
    pin!(bounds(host, budget, heap, object, call, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Phase::Length(object, next) => {
            let step = pin!(array_length::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(bounds(host, budget, heap, object, call, step)).await
        }
        Phase::Bound(bounds, next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(bounds.convert(host, budget, heap, call, step)).await
        }
        Phase::Species(slice, next) => {
            let step = pin!(array_species::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(slice.constructed(host, budget, heap, step)).await
        }
        Phase::Getter(copy) => pin!(copy.copy(host, budget, heap, Some(value))).await,
        Phase::Setter(target) => Ok(Step::Complete(BuiltinStep::Return(Value::Object(target)))),
    }
}

async fn bounds<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: ObjectId,
    call: Call<'_>,
    step: array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        array_length::Step::Length(n) => n,
        array_length::Step::Invoke(next) => {
            return Ok(next.map_resume(|r| Resume(Phase::Length(source, r))));
        }
    };
    let bounds = Bounds {
        source,
        length,
        start: None,
    };
    let step = pin!(primitive::begin(
        host,
        budget,
        heap,
        call.arg(0),
        Hint::Number
    ))
    .await?;
    pin!(bounds.convert(host, budget, heap, call, step)).await
}
