//! ECMA-262 push, pop, shift and unshift on array-like objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Push,
    Pop,
    Shift,
    Unshift,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Method, Receiver, jillclimb_array_length::Resume),
    First(Edit, jillclimb_array_read::Resume),
    Move(Edit, jillclimb_array_copy::Resume),
    Write(Edit, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Edit {
    object: ObjectId,
    length: Length,
    result: Value,
    next: Next,
}

impl Edit {
    fn new(object: ObjectId, method: Method, length: Length, items: usize) -> Option<Self> {
        let old = length.get();
        let (length, result, next) = match method {
            Method::Pop | Method::Shift if old == 0 => (length, Value::Undefined, Next::Length),
            Method::Pop | Method::Shift => {
                let length = Length::new(old.checked_sub(1)?)?;
                let shift = method == Method::Shift;
                (length, Value::Undefined, Next::First { shift })
            }
            Method::Push | Method::Unshift => {
                let length = Length::new(old.checked_add(items)?)?;
                let next = if items == 0 {
                    Next::Length
                } else if method == Method::Push {
                    Next::Add {
                        start: old,
                        item: 0,
                    }
                } else if old == 0 {
                    Next::Add { start: 0, item: 0 }
                } else {
                    Next::MoveUp(old)
                };
                (length, Value::Number(length.number()), next)
            }
        };
        Some(Self {
            object,
            length,
            result,
            next,
        })
    }

    /// Capture each source only at its turn. A setter resumes after the
    /// write. A getter resumes at the same index with its returned value.
    async fn apply<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        mut returned: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let len = self.length.get();
            let (target, action) = match self.next {
                Next::First { shift } => {
                    // Pop and shift read the removed element directly.
                    // Only the subsequent moves use HasProperty.
                    let index = if shift { 0 } else { len };
                    let got = if let Some((next, value)) = returned.take() {
                        pin!(next.resume(host, budget, heap, self.object, index, value)).await?
                    } else {
                        pin!(jillclimb_array_read::begin(
                            host,
                            budget,
                            heap,
                            self.object,
                            index,
                            jillclimb_array_read::Mode::Dense
                        ))
                        .await?
                    };
                    self.result = match got {
                        jillclimb_array_read::Step::Absent => Value::Undefined,
                        jillclimb_array_read::Step::Value(value) => value,
                        jillclimb_array_read::Step::Invoke(step) => {
                            return Ok(step.map_resume(|r| Resume(Phase::First(self, r))));
                        }
                    };
                    self.next = if shift && len > 0 {
                        Next::MoveDown(len)
                    } else {
                        Next::Delete
                    };
                    continue;
                }
                Next::MoveDown(count) | Next::MoveUp(count) => {
                    let (from, to, mode) = if matches!(self.next, Next::MoveUp(_)) {
                        self.next = Next::Add { start: 0, item: 0 };
                        (0, args.len(), Mode::MoveBackward)
                    } else {
                        self.next = Next::Delete;
                        (1, 0, Mode::MoveForward)
                    };
                    let range = Range {
                        source: self.object,
                        target: self.object,
                        from,
                        to,
                        count,
                        mode,
                    };
                    let pending = pin!(range.begin(host, budget, heap)).await?;
                    if let Some(step) = pending {
                        return Ok(step.map_resume(|r| Resume(Phase::Move(self, r))));
                    }
                    continue;
                }
                Next::Add { start, item } => {
                    let Some(&argument) = args.get(item) else {
                        self.next = Next::Length;
                        continue;
                    };
                    self.next = Next::Add {
                        start,
                        item: item.checked_add(1).ok_or(Fault::Overflow)?,
                    };
                    (
                        start.checked_add(item).ok_or(Fault::Overflow)?,
                        Action::Set(argument),
                    )
                }
                Next::Delete => {
                    self.next = Next::Length;
                    (len, Action::Delete)
                }
                Next::Length => {
                    self.next = Next::Done;
                    let pending = pin!(jillclimb_array_write::length(
                        host,
                        budget,
                        heap,
                        self.object,
                        self.length
                    ))
                    .await?;
                    if let Some(step) = pending {
                        return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
                    }
                    continue;
                }
                Next::Done => return Ok(Step::Complete(BuiltinStep::Return(self.result))),
            };
            let pending = pin!(jillclimb_array_write::begin(
                host,
                budget,
                heap,
                self.object,
                target,
                action
            ))
            .await?;
            if let Some(step) = pending {
                return Ok(step.map_resume(|r| Resume(Phase::Write(self, r))));
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    First { shift: bool },
    MoveDown(usize),
    MoveUp(usize),
    Add { start: usize, item: usize },
    Delete,
    Length,
    Done,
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
    pin!(edit(host, budget, heap, receiver, method, call.args, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => return Ok(Step::Complete(BuiltinStep::Throw(reason))),
    };
    match resume.0 {
        Phase::Length(method, receiver, state) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await?;
            pin!(edit(host, budget, heap, receiver, method, call.args, step)).await
        }
        Phase::First(state, next) => {
            pin!(state.apply(host, budget, heap, call.args, Some((next, value)))).await
        }
        Phase::Move(state, next) => {
            let pending = pin!(next.resume(host, budget, heap, value)).await?;
            if let Some(step) = pending {
                return Ok(step.map_resume(|r| Resume(Phase::Move(state, r))));
            }
            pin!(state.apply(host, budget, heap, call.args, None)).await
        }
        Phase::Write(state, next) => {
            if !next.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            pin!(state.apply(host, budget, heap, call.args, None)).await
        }
    }
}

async fn edit<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Receiver,
    method: Method,
    args: &[Value],
    step: jillclimb_array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        jillclimb_array_length::Step::Length(length) => length,
        jillclimb_array_length::Step::Invoke(next) => {
            return Ok(next.map_resume(|state| Resume(Phase::Length(method, receiver, state))));
        }
    };
    let source = receiver.value();
    if let Value::Object(object) = source {
        let Some(edit) = Edit::new(object, method, length, args.len()) else {
            return Ok(TYPE_ERROR);
        };
        return pin!(edit.apply(host, budget, heap, args, None)).await;
    }
    pin!(private(host, budget, heap, source, method, length, args)).await
}

/// A still-private box only escapes through a guest invocation.
/// Run its ordinary mutations in a batch which drops on all other exits.
async fn private<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: Value,
    method: Method,
    length: Length,
    args: &[Value],
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let text = matches!(source, Value::String(_));
    if text && (args.is_empty() || matches!(method, Method::Pop | Method::Shift)) {
        return Ok(TYPE_ERROR);
    }
    let old = length.get();
    let writes = match method {
        Method::Pop => 0,
        Method::Shift => inherited_moves(host, budget, heap, source, old.saturating_sub(1))?,
        Method::Push | Method::Unshift => {
            if old.checked_add(args.len()).and_then(Length::new).is_none() {
                return Ok(TYPE_ERROR);
            }
            if method == Method::Push || args.is_empty() || old == 0 {
                args.len()
            } else if text {
                // Only moves beyond the immutable indices can succeed.
                // Their inherited setters may see all preceding writes.
                old.min(args.len())
            } else {
                inherited_moves(host, budget, heap, source, old)?
                    .checked_add(args.len())
                    .ok_or(Fault::Overflow)?
            }
        }
    };
    // One box, one key and descriptor per write, and room for
    // length or the key of a pending intercepted read. A decimal
    // index up to 2^53 - 1 takes at most 16 UTF-16 code units.
    let names = writes.checked_add(1).ok_or(Fault::Overflow)?;
    let slots = names
        .checked_mul(2)
        .and_then(|n| n.checked_add(1))
        .ok_or(Fault::Overflow)?;
    let units = names.checked_mul(16).ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let object = jillclimb_to_object::to_object_in(host, budget, &mut batch, source)?
        .ok_or(Fault::InvalidState)?;
    let edit = Edit::new(object, method, length, args.len()).ok_or(Fault::InvalidState)?;
    let step = pin!(edit.apply(host, budget, &mut batch, args, None)).await?;
    budget.check(host)?;
    if !matches!(step, Step::Complete(_)) {
        batch.commit();
    }
    Ok(step)
}

/// On a new non-String box only inherited properties can supply the
/// elements being moved. Both directions read each source before it
/// is overwritten. Missing sources require no new property storage.
fn inherited_moves<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    source: Value,
    limit: usize,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    if limit == 0 {
        return Ok(0);
    }
    let mut next = jillclimb_to_object::wrapper_prototype(host, budget, heap, source)?;
    let mut remaining = heap.slot_count()?;
    let mut count = 0_usize;
    while let Some(id) = next {
        budget.charge(host, Resource::Fuel, 1)?;
        remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
        // Intercepted reads exit the batch before their result is written.
        if matches!(
            heap.kind(id)?,
            ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
        ) {
            break;
        }
        count = count
            .checked_add(heap.own_key_count(host, budget, id)?)
            .ok_or(Fault::Overflow)?;
        if count >= limit {
            return Ok(limit);
        }
        next = heap.prototype(id)?;
    }
    Ok(count)
}
