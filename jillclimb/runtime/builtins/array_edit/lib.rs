//! In-place Array range edits. Each call resumes at
//! the next observable property operation, retaining the original length.
#![no_std]

use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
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
pub enum Method {
    Reverse,
    CopyWithin {
        target: Value,
        start: Value,
        end: Value,
    },
    Fill {
        value: Value,
        start: Value,
        end: Value,
    },
}

impl Method {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: Value,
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
            Self::CopyWithin { target, start, end } => Bound::Target { target, start, end },
            Self::Fill { value, start, end } => Bound::Start {
                edit: Edit::Fill(value),
                start,
                end,
            },
        };
        let bounds = Bounds {
            receiver,
            length,
            arg,
        };
        pin!(bounds.run(host, budget, heap, None)).await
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
        mut resumed: Option<(jillclimb_primitive::Resume, Value)>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (edit, start, end) = loop {
            let input = match self.arg {
                Bound::Target { target, .. } => target,
                Bound::Start { start, .. } => start,
                Bound::End {
                    edit,
                    start,
                    end: Value::Undefined,
                } => break (edit, start, self.length.get()),
                Bound::End { end, .. } => end,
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
                    input,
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
            let index = self.length.clamped_index(to_integer_saturating(n));
            self.arg = match self.arg {
                Bound::Target { start, end, .. } => Bound::Start {
                    edit: Edit::CopyWithin(index),
                    start,
                    end,
                },
                Bound::Start { edit, end, .. } => Bound::End {
                    edit,
                    start: index,
                    end,
                },
                Bound::End { edit, start, .. } => break (edit, start, index),
            };
        };
        // Every UTF-16 index within a primitive string is an immutable
        // own property. Complete all conversions before reporting failure.
        let writes =
            start < end && !matches!(edit, Edit::CopyWithin(to) if to >= self.length.get());
        if writes && matches!(self.receiver, Value::String(_)) {
            return Ok(TYPE_ERROR);
        }
        let object = pin!(to_object(host, budget, heap, self.receiver))
            .await?
            .ok_or(Fault::InvalidState)?;
        if !writes {
            return Ok(returned(object));
        }
        match edit {
            Edit::CopyWithin(target) => {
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
            }
            Edit::Fill(value) => {
                let cursor = Fill {
                    object,
                    value,
                    index: start,
                    end,
                };
                pin!(cursor.run(host, budget, heap)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Bound {
    Target {
        target: Value,
        start: Value,
        end: Value,
    },
    Start {
        edit: Edit,
        start: Value,
        end: Value,
    },
    End {
        edit: Edit,
        start: usize,
        end: Value,
    },
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    CopyWithin(usize),
    Fill(Value),
}

#[derive(Clone, Copy, Debug)]
struct Fill {
    object: ObjectId,
    value: Value,
    index: usize,
    end: usize,
}

impl Fill {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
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
                Action::Set(self.value)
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
            budget.charge_fuel(host, 1).await?;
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
                    pin!(next.resume(host, budget, heap, value)).await?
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
    method: Method,
    receiver: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(mut receiver) = Receiver::new(receiver) else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(jillclimb_array_length::of(
        host,
        budget,
        heap,
        &mut receiver
    ))
    .await?;
    pin!(method.length(host, budget, heap, receiver.value(), step)).await
}

/// The enclosing native frame propagates any throw from a nested call.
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
            pin!(method.length(host, budget, heap, receiver, step)).await
        }
        Phase::Bound(bounds, next) => {
            pin!(bounds.run(host, budget, heap, Some((next, value)))).await
        }
        Phase::Fill(cursor, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            pin!(cursor.run(host, budget, heap)).await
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
            let target = next.range(heap)?.target;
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
