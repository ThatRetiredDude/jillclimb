//! Array.prototype.splice and toSpliced share argument conversion but
//! observe different ranges and use different result constructors.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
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
    Species(Plan, jillclimb_array_species::Resume),
    Copy(Edit, jillclimb_array_copy::Resume),
    Write(Edit, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    receiver: Value,
    copy: bool,
}

impl Input {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        step: jillclimb_array_length::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(n) => n,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Phase::Length(self, r))));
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
            call.arg(0),
            Hint::Number
        ))
        .await?;
        pin!(bounds.convert(host, budget, heap, call, step)).await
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
        call: Call<'_>,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = self.length.get();
        let (start, removed) = loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(Phase::Bound(self, r))));
            };
            let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            if let Some(start) = self.start {
                let max = length.checked_sub(start).ok_or(Fault::InvalidState)?;
                break (start, Length::from_number(number).get().min(max));
            }
            let start = self.length.clamped_index(to_integer_saturating(number));
            match call.args.len() {
                0 => break (start, 0),
                1 => break (start, length.checked_sub(start).ok_or(Fault::InvalidState)?),
                _ => {}
            }
            self.start = Some(start);
            step = pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                call.arg(1),
                Hint::Number
            ))
            .await?;
        };
        let kept = length.checked_sub(removed).ok_or(Fault::InvalidState)?;
        let new_length = kept
            .checked_add(call.args.len().saturating_sub(2))
            .ok_or(Fault::Overflow)?;
        let Some(updated) = Length::new(new_length) else {
            return Ok(TYPE_ERROR);
        };
        let removed = Length::new(removed).ok_or(Fault::InvalidState)?;
        let Input { receiver, copy } = self.input;
        if copy && kept == 0 {
            // No source property can be observed after argument conversion.
            let items = call.args.get(2..).unwrap_or(&[]);
            let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
            let done = pin!(jillclimb_array_species::array_from_values(
                host, budget, heap, items, prototype
            ))
            .await?;
            return Ok(Step::Complete(done));
        }
        let (source, result) = if let Value::Object(source) = receiver {
            let result = if copy {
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
            let count = if copy { updated } else { removed };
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
            copy,
            length,
            start,
            removed,
            updated,
        };
        pin!(plan.constructed(host, budget, heap, call, result)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    source: ObjectId,
    copy: bool,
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
        call: Call<'_>,
        step: CallStep<jillclimb_array_species::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(result)) = step else {
            return Ok(step.map_resume(|r| Resume(Phase::Species(self, r))));
        };
        let Value::Object(result) = result else {
            return Err(Fault::InvalidState);
        };
        let edit = Edit {
            plan: self,
            result,
            next: Task::First,
        };
        pin!(edit.run(host, budget, heap, call)).await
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
        call: Call<'_>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let items = call.args.get(2..).unwrap_or(&[]);
        let Plan {
            source,
            copy,
            length,
            start,
            removed,
            updated,
        } = self.plan;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let range = match self.next {
                Task::First => {
                    let (from, count, mode) = if copy {
                        self.next = Task::Insert(0);
                        (0, start, Mode::Dense)
                    } else {
                        self.next = Task::ResultLength;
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
                    let from = start.checked_add(removed.get()).ok_or(Fault::Overflow)?;
                    let to = start.checked_add(items.len()).ok_or(Fault::Overflow)?;
                    let count = length.checked_sub(from).ok_or(Fault::InvalidState)?;
                    let (target, mode) = if copy {
                        self.next = Task::Done;
                        (self.result, Mode::Dense)
                    } else {
                        self.next = Task::Trim(length);
                        let mode = match to.cmp(&from) {
                            Ordering::Less => Mode::MoveForward,
                            Ordering::Greater => Mode::MoveBackward,
                            Ordering::Equal => continue,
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
                        return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
                    }
                    continue;
                }
                Task::Insert(index) => {
                    let Some(&value) = items.get(index) else {
                        self.next = if copy { Task::Tail } else { Task::SourceLength };
                        continue;
                    };
                    let to = start.checked_add(index).ok_or(Fault::Overflow)?;
                    self.next = Task::Insert(index.checked_add(1).ok_or(Fault::Overflow)?);
                    let (target, action) = if copy {
                        (self.result, Action::Define(value))
                    } else {
                        (source, Action::Set(value))
                    };
                    let write = pin!(jillclimb_array_write::begin(
                        host, budget, heap, target, to, action
                    ))
                    .await?;
                    if let Some(step) = write {
                        return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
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
                        return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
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
                return Ok(step.map_resume(|r| Resume(Phase::Copy(self, r))));
            }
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
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if !matches!(method, ArrayMethod::Splice | ArrayMethod::ToSpliced) {
        return Err(Fault::Unsupported);
    }
    let copy = method == ArrayMethod::ToSpliced;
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
        copy,
    };
    pin!(input.length(host, budget, heap, call, step)).await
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
    let edit = match resume.0 {
        Phase::Length(input, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(input.length(host, budget, heap, call, step)).await;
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
            return pin!(bounds.convert(host, budget, heap, call, step)).await;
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
            return pin!(plan.constructed(host, budget, heap, call, step)).await;
        }
        Phase::Copy(edit, next) => {
            if let Some(step) = pin!(next.resume(host, budget, heap, value)).await? {
                return Ok(step.map_resume(|r| Resume(Phase::Copy(edit, r))));
            }
            edit
        }
        Phase::Write(edit, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            edit
        }
    };
    pin!(edit.run(host, budget, heap, call)).await
}
