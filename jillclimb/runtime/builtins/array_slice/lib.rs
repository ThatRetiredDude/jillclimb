//! ECMA-262 Array.prototype.slice. Bounds are fixed before species creation.
//! Read each source property at its turn, preserving absent properties.
#![no_std]

use core::pin::pin;

use jillclimb_array_copy::Range;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Input, jillclimb_array_length::Resume),
    Bound(Bounds, jillclimb_primitive::Resume),
    Species(Slice, jillclimb_array_species::Resume),
    Copy(jillclimb_array_copy::Resume),
    Setter(ObjectId, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    receiver: Value,
    start: Value,
    end: Value,
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    receiver: Value,
    end: Value,
    length: Length,
    start: Option<usize>,
}

impl Bounds {
    async fn convert<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (start, end) = loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(Phase::Bound(self, r))));
            };
            let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            let index = self.length.clamped_index(to_integer_saturating(n));
            if let Some(start) = self.start {
                break (start, index);
            }
            let end = self.end;
            if matches!(end, Value::Undefined) {
                break (index, self.length.get());
            }
            self.start = Some(index);
            step = pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                end,
                Hint::Number
            ))
            .await?;
        };
        let count = Length::new(end.saturating_sub(start)).ok_or(Fault::Overflow)?;
        let (source, step) = if let Value::Object(source) = self.receiver {
            let step = pin!(jillclimb_array_species::begin(
                host,
                budget,
                heap,
                source,
                count.get()
            ))
            .await?;
            (source, step)
        } else if count.get() == 0 {
            let result = pin!(jillclimb_array_species::array_create(
                host, budget, heap, 0, None
            ))
            .await?;
            return Ok(Step::Complete(result));
        } else {
            let Ok(length) = u32::try_from(count.get()) else {
                return Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Range)));
            };
            let (source, target) = pin!(jillclimb_array_species::boxed(
                host,
                budget,
                heap,
                self.receiver,
                length
            ))
            .await?;
            (
                source,
                CallStep::Complete(BuiltinStep::Return(Value::Object(target))),
            )
        };
        let slice = Slice {
            source,
            start,
            count,
        };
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
        step: CallStep<jillclimb_array_species::Resume>,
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
        let range = Range {
            source: self.source,
            target,
            from: self.start,
            to: 0,
            count: self.count.get(),
            mode: jillclimb_array_copy::Mode::Sparse,
        };
        let pending = pin!(range.begin(host, budget, heap)).await?;
        pin!(copied(host, budget, heap, range, pending)).await
    }
}

async fn copied<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    range: Range,
    pending: Option<CallStep<jillclimb_array_copy::Resume>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(step) = pending {
        return Ok(step.map_resume(|r| Resume(Phase::Copy(r))));
    }
    let target = range.target;
    let count = Length::new(range.count).ok_or(Fault::InvalidState)?;
    if let Some(step) = pin!(jillclimb_array_write::length(
        host, budget, heap, target, count
    ))
    .await?
    {
        return Ok(step.map_resume(|r| Resume(Phase::Setter(target, r))));
    }
    Ok(Step::Complete(BuiltinStep::Return(Value::Object(target))))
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
    let Some(mut receiver) = Receiver::new(call.receiver) else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(jillclimb_array_length::of(
        host,
        budget,
        heap,
        &mut receiver
    ))
    .await?;
    let input = Input {
        receiver: receiver.value(),
        start: call.arg(0),
        end: call.arg(1),
    };
    pin!(bounds(host, budget, heap, input, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Phase::Length(input, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(bounds(host, budget, heap, input, step)).await
        }
        Phase::Bound(bounds, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(bounds.convert(host, budget, heap, step)).await
        }
        Phase::Species(slice, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(slice.constructed(host, budget, heap, step)).await
        }
        Phase::Copy(copy) => {
            let pending = pin!(copy.resume(host, budget, heap, value)).await?;
            let range = copy.range(heap)?;
            pin!(copied(host, budget, heap, range, pending)).await
        }
        Phase::Setter(target, write) => {
            if !write.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            Ok(Step::Complete(BuiltinStep::Return(Value::Object(target))))
        }
    }
}

async fn bounds<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: Input,
    step: jillclimb_array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        jillclimb_array_length::Step::Length(n) => n,
        jillclimb_array_length::Step::Invoke(next) => {
            return Ok(next.map_resume(|r| Resume(Phase::Length(input, r))));
        }
    };
    let bounds = Bounds {
        receiver: input.receiver,
        end: input.end,
        length,
        start: None,
    };
    let step = pin!(jillclimb_primitive::begin(
        host,
        budget,
        heap,
        input.start,
        Hint::Number
    ))
    .await?;
    pin!(bounds.convert(host, budget, heap, step)).await
}
