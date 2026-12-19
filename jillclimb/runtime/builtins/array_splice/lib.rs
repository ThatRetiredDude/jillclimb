//! Array.prototype.splice and toSpliced share argument conversion but
//! observe different ranges and use different result constructors.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Phase>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_array_like::Arguments<2>, Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Input, jillclimb_array_length::Resume),
    Bound(Bounds, jillclimb_primitive::Resume),
    Species(Plan, jillclimb_array_species::Resume),
    Copy(Plan, ObjectId, CopyStage, jillclimb_array_copy::Resume),
    Write(Edit, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    receiver: Value,
    method: Method,
    start: Value,
    delete: Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Splice,
    ToSpliced,
}

#[derive(Clone, Copy, Debug)]
enum Delete {
    None,
    Rest,
    Count(Value),
}

impl Input {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: &[Value],
        step: jillclimb_array_length::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(n) => n,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Phase::Length(self, r)));
            }
        };
        let bounds = Bounds {
            input: self,
            length,
            start: None,
        };
        let step = pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            self.start,
            Hint::Number
        ))
        .await?;
        pin!(bounds.convert(host, budget, heap, items, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    input: Input,
    length: Length,
    start: Option<usize>,
}

impl Bounds {
    async fn convert<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: &[Value],
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = self.length.get();
        let (start, removed) = loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Phase::Bound(self, r)));
            };
            let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            if let Some(start) = self.start {
                let max = length.checked_sub(start).ok_or(Fault::InvalidState)?;
                break (start, Length::from_number(number).get().min(max));
            }
            let start = self.length.clamped_index(to_integer_saturating(number));
            let count = match self.input.delete {
                Delete::None => break (start, 0),
                Delete::Rest => {
                    break (start, length.checked_sub(start).ok_or(Fault::InvalidState)?);
                }
                Delete::Count(value) => value,
            };
            self.start = Some(start);
            step = pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                count,
                Hint::Number
            ))
            .await?;
        };
        let kept = length.checked_sub(removed).ok_or(Fault::InvalidState)?;
        let new_length = kept.checked_add(items.len()).ok_or(Fault::Overflow)?;
        let Some(updated) = Length::new(new_length) else {
            return Ok(TYPE_ERROR);
        };
        let removed = Length::new(removed).ok_or(Fault::InvalidState)?;
        let Input {
            receiver, method, ..
        } = self.input;
        if method == Method::ToSpliced && kept == 0 {
            // No source property can be observed after argument conversion.
            let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
            let done = pin!(jillclimb_array_species::array_from_values(
                host, budget, heap, items, prototype
            ))
            .await?;
            return Ok(Step::Complete(done));
        }
        let (source, result) = if let Value::Object(source) = receiver {
            let result = if method == Method::ToSpliced {
                let done = pin!(jillclimb_array_species::array_create(
                    host,
                    budget,
                    heap,
                    updated.get(),
                    None
                ))
                .await?;
                CallStep::Complete(done)
            } else {
                pin!(jillclimb_array_species::begin(
                    host,
                    budget,
                    heap,
                    source,
                    removed.get()
                ))
                .await?
            };
            (source, result)
        } else {
            let count = if method == Method::ToSpliced {
                updated
            } else {
                removed
            };
            let Ok(count) = u32::try_from(count.get()) else {
                return Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Range)));
            };
            let (source, result) = pin!(jillclimb_array_species::boxed(
                host, budget, heap, receiver, count
            ))
            .await?;
            (
                source,
                CallStep::Complete(BuiltinStep::Return(Value::Object(result))),
            )
        };
        let plan = Plan {
            source,
            method,
            length,
            start,
            removed,
            updated,
        };
        pin!(plan.constructed(host, budget, heap, items, result)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    source: ObjectId,
    method: Method,
    length: usize,
    start: usize,
    removed: Length,
    updated: Length,
}

impl Plan {
    async fn constructed<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: &[Value],
        step: CallStep<jillclimb_array_species::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(result)) = step else {
            return Ok(step.map_resume(|r| Phase::Species(self, r)));
        };
        let Value::Object(result) = result else {
            return Err(Fault::InvalidState);
        };
        let edit = Edit {
            plan: self,
            result,
            next: Task::First,
        };
        pin!(edit.run(host, budget, heap, items)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Edit {
    plan: Plan,
    result: ObjectId,
    next: Task,
}

impl Edit {
    /// A splice copies the deleted indices, moves its tail, trims, then
    /// inserts. A copy reads only the retained prefix and suffix.
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Plan {
            source,
            method,
            length,
            start,
            removed,
            updated,
        } = self.plan;
        loop {
            budget.charge_fuel(host, 1).await?;
            let stage;
            let range = match self.next {
                Task::First => {
                    stage = CopyStage::First;
                    let (from, count, mode) = if method == Method::ToSpliced {
                        (0, start, Mode::Dense)
                    } else {
                        (start, removed.get(), Mode::Sparse)
                    };
                    Range {
                        source,
                        target: self.result,
                        from,
                        to: 0,
                        count,
                        mode,
                    }
                }
                Task::Tail => {
                    stage = CopyStage::Tail;
                    let from = start.checked_add(removed.get()).ok_or(Fault::Overflow)?;
                    let to = start.checked_add(items.len()).ok_or(Fault::Overflow)?;
                    let count = length.checked_sub(from).ok_or(Fault::InvalidState)?;
                    let (target, mode) = if method == Method::ToSpliced {
                        (self.result, Mode::Dense)
                    } else {
                        let mode = match to.cmp(&from) {
                            Ordering::Less => Mode::MoveForward,
                            Ordering::Greater => Mode::MoveBackward,
                            Ordering::Equal => {
                                self.next = stage.after(self.plan);
                                continue;
                            }
                        };
                        (source, mode)
                    };
                    Range {
                        source,
                        target,
                        from,
                        to,
                        count,
                        mode,
                    }
                }
                Task::Trim(end) => {
                    if end <= updated.get() {
                        self.next = Task::Insert(0);
                        continue;
                    }
                    let index = end.checked_sub(1).ok_or(Fault::InvalidState)?;
                    self.next = Task::Trim(index);
                    let write = pin!(jillclimb_array_write::begin(
                        host,
                        budget,
                        heap,
                        source,
                        index,
                        Action::Delete
                    ))
                    .await?;
                    if let Some(step) = write {
                        return Ok(step.map_resume(|r| Phase::Write(self, r)));
                    }
                    continue;
                }
                Task::Insert(index) => {
                    let Some(&value) = items.get(index) else {
                        self.next = if method == Method::ToSpliced {
                            Task::Tail
                        } else {
                            Task::SourceLength
                        };
                        continue;
                    };
                    let to = start.checked_add(index).ok_or(Fault::Overflow)?;
                    self.next = Task::Insert(index.checked_add(1).ok_or(Fault::Overflow)?);
                    let (target, action) = if method == Method::ToSpliced {
                        (self.result, Action::Define(value))
                    } else {
                        (source, Action::Set(value))
                    };
                    let write = pin!(jillclimb_array_write::begin(
                        host, budget, heap, target, to, action
                    ))
                    .await?;
                    if let Some(step) = write {
                        return Ok(step.map_resume(|r| Phase::Write(self, r)));
                    }
                    continue;
                }
                Task::ResultLength | Task::SourceLength => {
                    let (target, len) = if matches!(self.next, Task::ResultLength) {
                        self.next = Task::Tail;
                        (self.result, removed)
                    } else {
                        self.next = Task::Done;
                        (source, updated)
                    };
                    if let Some(step) = pin!(jillclimb_array_write::length(
                        host, budget, heap, target, len
                    ))
                    .await?
                    {
                        return Ok(step.map_resume(|r| Phase::Write(self, r)));
                    }
                    continue;
                }
                Task::Done => {
                    return Ok(Step::Complete(BuiltinStep::Return(Value::Object(
                        self.result,
                    ))));
                }
            };
            if let Some(step) = pin!(range.begin(host, budget, heap)).await? {
                return Ok(step.map_resume(|r| Phase::Copy(self.plan, self.result, stage, r)));
            }
            self.next = stage.after(self.plan);
        }
    }
}

/// A pending range cannot resume in the middle of a trim or insertion.
#[derive(Clone, Copy, Debug)]
enum CopyStage {
    First,
    Tail,
}

impl CopyStage {
    const fn after(self, plan: Plan) -> Task {
        match (self, plan.method) {
            (Self::First, Method::Splice) => Task::ResultLength,
            (Self::First, Method::ToSpliced) => Task::Insert(0),
            (Self::Tail, Method::Splice) => Task::Trim(plan.length),
            (Self::Tail, Method::ToSpliced) => Task::Done,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Task {
    First,
    ResultLength,
    Tail,
    Trim(usize),
    Insert(usize),
    SourceLength,
    Done,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let step = pin!(start(host, budget, heap, method, call)).await?;
    step.try_map_resume(|next| {
        let frame = jillclimb_array_like::Arguments::capture(heap, call.args)?;
        Ok(Resume(frame, next))
    })
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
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
    let (delete, items): (_, &[Value]) = match call.args {
        [] => (Delete::None, &[]),
        [_] => (Delete::Rest, &[]),
        [_, count, items @ ..] => (Delete::Count(*count), items),
    };
    let input = Input {
        receiver: receiver.value(),
        method,
        start: call.arg(0),
        delete,
    };
    pin!(input.length(host, budget, heap, items, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    args: &[Value],
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Resume(frame, phase) = resume;
    let (items, value) = match frame.reply(host, budget, heap, args, result).await? {
        Ok(reply) => reply,
        Err(reason) => return Ok(CallStep::Complete(BuiltinStep::Throw(reason))),
    };
    let step = pin!(advance(host, budget, heap, phase, items, value)).await?;
    Ok(step.map_resume(|next| Resume(frame, next)))
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    phase: Phase,
    items: &[Value],
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let edit = match phase {
        Phase::Length(input, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(input.length(host, budget, heap, items, step)).await;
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
            return pin!(bounds.convert(host, budget, heap, items, step)).await;
        }
        Phase::Species(plan, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(plan.constructed(host, budget, heap, items, step)).await;
        }
        Phase::Copy(plan, result, stage, next) => {
            if let Some(step) = pin!(next.resume(host, budget, heap, value)).await? {
                return Ok(step.map_resume(|r| Phase::Copy(plan, result, stage, r)));
            }
            Edit {
                plan,
                result,
                next: stage.after(plan),
            }
        }
        Phase::Write(edit, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            edit
        }
    };
    pin!(edit.run(host, budget, heap, items)).await
}
