//! In-place Array range edits. Each call resumes at
//! the next observable property operation, retaining the original length.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::ArrayMethod;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Value, Method, jillclimb_array_length::Resume),
    Bound(Bounds, jillclimb_primitive::Resume),
    Copy(jillclimb_array_copy::Resume),
    Fill(Fill, jillclimb_array_write::Resume),
    Read(Reverse, jillclimb_array_read::Resume),
    Write(Reverse, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Reverse,
    CopyWithin,
    Fill,
}

impl Method {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: Value,
        call: Call<'_>,
        step: jillclimb_array_length::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(length) => length,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Phase::Length(receiver, self, r))));
            }
        };
        let arg = match self {
            Self::Reverse => {
                if matches!(receiver, Value::String(_)) && length.get() > 1 {
                    return Ok(TYPE_ERROR);
                }
                let object = pin!(to_object(host, budget, heap, receiver))
                    .await?
                    .ok_or(Fault::InvalidState)?;
                let cursor = Reverse {
                    object,
                    lower: 0,
                    upper: length.get().saturating_sub(1),
                    stage: Stage::Lower,
                };
                return pin!(cursor.run(host, budget, heap, None)).await;
            }
            Self::CopyWithin => Bound::Target,
            Self::Fill => Bound::Start(None),
        };
        let bounds = Bounds {
            receiver,
            length,
            arg,
        };
        pin!(bounds.run(host, budget, heap, call, None)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    receiver: Value,
    length: Length,
    arg: Bound,
}

impl Bounds {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        mut resumed: Option<(jillclimb_primitive::Resume, Value)>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (target, start, end) = loop {
            let offset = match self.arg {
                Bound::Target => 0,
                Bound::Start(_) => 1,
                Bound::End(to, from) => {
                    if matches!(call.arg(2), Value::Undefined) {
                        break (to, from, self.length.get());
                    }
                    2
                }
            };
            let step = if let Some((r, value)) = resumed.take() {
                pin!(jillclimb_primitive::resume(
                    host,
                    budget,
                    heap,
                    r,
                    Ok(value)
                ))
                .await?
            } else {
                pin!(jillclimb_primitive::begin(
                    host,
                    budget,
                    heap,
                    call.arg(offset),
                    Hint::Number
                ))
                .await?
            };
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(Phase::Bound(self, r))));
            };
            let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            let n = to_integer_saturating(n);
            self.arg = match self.arg {
                Bound::Target => Bound::Start(Some(self.length.clamped_index(n))),
                Bound::Start(to) => Bound::End(to, self.length.clamped_index(n)),
                Bound::End(to, from) => break (to, from, self.length.clamped_index(n)),
            };
        };
        // Every UTF-16 index within a primitive string is an immutable
        // own property. Complete all conversions before reporting failure.
        let writes = start < end && target.is_none_or(|to| to < self.length.get());
        if writes && matches!(self.receiver, Value::String(_)) {
            return Ok(TYPE_ERROR);
        }
        let object = pin!(to_object(host, budget, heap, self.receiver))
            .await?
            .ok_or(Fault::InvalidState)?;
        if !writes {
            return Ok(returned(object));
        }
        if let Some(target) = target {
            let available = self
                .length
                .get()
                .checked_sub(target)
                .ok_or(Fault::InvalidState)?;
            let count = end.saturating_sub(start).min(available);
            let last = start.checked_add(count).ok_or(Fault::Overflow)?;
            let mode = if start < target && target < last {
                Mode::MoveBackward
            } else {
                Mode::MoveForward
            };
            let range = Range {
                source: object,
                target: object,
                from: start,
                to: target,
                count,
                mode,
            };
            let pending = pin!(range.begin(host, budget, heap)).await?;
            Ok(copied(pending, object))
        } else {
            let cursor = Fill {
                object,
                index: start,
                end,
            };
            pin!(cursor.run(host, budget, heap, call.arg(0))).await
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Bound {
    Target,
    Start(Option<usize>),
    End(Option<usize>, usize),
}

#[derive(Clone, Copy, Debug)]
struct Fill {
    object: ObjectId,
    index: usize,
    end: usize,
}

impl Fill {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while self.index < self.end {
            let index = self.index;
            self.index = index.checked_add(1).ok_or(Fault::Overflow)?;
            let pending = pin!(jillclimb_array_write::begin(
                host,
                budget,
                heap,
                self.object,
                index,
                Action::Set(value)
            ))
            .await?;
            if let Some(step) = pending {
                return Ok(step.map_resume(|r| Resume(Phase::Fill(self, r))));
            }
        }
        Ok(returned(self.object))
    }
}

#[derive(Clone, Copy, Debug)]
struct Reverse {
    object: ObjectId,
    lower: usize,
    upper: usize,
    stage: Stage,
}

impl Reverse {
    fn advance<E>(&mut self) -> Result<(), Fault<E>> {
        self.lower = self.lower.checked_add(1).ok_or(Fault::Overflow)?;
        self.upper = self.upper.checked_sub(1).ok_or(Fault::InvalidState)?;
        self.stage = Stage::Lower;
        Ok(())
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut resumed: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while self.lower < self.upper {
            budget.charge(host, Resource::Fuel, 1)?;
            // Each pair reads the lower property and then the upper.
            // Even a deletion occurs in that order after both reads.
            let (index, value) = if let Stage::StoreLower(lower) = self.stage {
                let index = self.upper;
                self.advance()?;
                (index, lower)
            } else {
                let index = if matches!(self.stage, Stage::Lower) {
                    self.lower
                } else {
                    self.upper
                };
                let got = if let Some((next, value)) = resumed.take() {
                    pin!(next.resume(host, budget, heap, self.object, index, value)).await?
                } else {
                    pin!(jillclimb_array_read::begin(
                        host,
                        budget,
                        heap,
                        self.object,
                        index,
                        jillclimb_array_read::Mode::Sparse
                    ))
                    .await?
                };
                let got = match got {
                    jillclimb_array_read::Step::Absent => None,
                    jillclimb_array_read::Step::Value(value) => Some(value),
                    jillclimb_array_read::Step::Invoke(step) => {
                        return Ok(step.map_resume(|r| Resume(Phase::Read(self, r))));
                    }
                };
                let Stage::Upper(lower) = self.stage else {
                    self.stage = Stage::Upper(got);
                    continue;
                };
                if lower.is_none() && got.is_none() {
                    self.advance()?;
                    continue;
                }
                self.stage = Stage::StoreLower(lower);
                (self.lower, got)
            };
            let action = value.map_or(Action::Delete, Action::Set);
            let pending = pin!(jillclimb_array_write::begin(
                host,
                budget,
                heap,
                self.object,
                index,
                action
            ))
            .await?;
            if let Some(step) = pending {
                return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
            }
        }
        Ok(returned(self.object))
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Lower,
    Upper(Option<Value>),
    StoreLower(Option<Value>),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let method = if method == ArrayMethod::CopyWithin {
        Method::CopyWithin
    } else if method == ArrayMethod::Fill {
        Method::Fill
    } else if method == ArrayMethod::Reverse {
        Method::Reverse
    } else {
        return Err(Fault::Unsupported);
    };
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
    pin!(method.length(host, budget, heap, receiver.value(), call, step)).await
}

/// The enclosing native frame propagates any throw from a nested call.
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
    budget.check(host)?;
    heap.check_value(value)?;
    match resume.0 {
        Phase::Length(receiver, method, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(method.length(host, budget, heap, receiver, call, step)).await
        }
        Phase::Bound(bounds, next) => {
            pin!(bounds.run(host, budget, heap, call, Some((next, value)))).await
        }
        Phase::Fill(cursor, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            pin!(cursor.run(host, budget, heap, call.arg(0))).await
        }
        Phase::Read(cursor, next) => {
            pin!(cursor.run(host, budget, heap, Some((next, value)))).await
        }
        Phase::Write(cursor, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            pin!(cursor.run(host, budget, heap, None)).await
        }
        Phase::Copy(next) => {
            let target = next.range().target;
            let pending = pin!(next.resume(host, budget, heap, value)).await?;
            Ok(copied(pending, target))
        }
    }
}

fn copied(pending: Option<CallStep<jillclimb_array_copy::Resume>>, target: ObjectId) -> Step {
    if let Some(step) = pending {
        step.map_resume(|r| Resume(Phase::Copy(r)))
    } else {
        returned(target)
    }
}

const fn returned(target: ObjectId) -> Step {
    Step::Complete(BuiltinStep::Return(Value::Object(target)))
}
