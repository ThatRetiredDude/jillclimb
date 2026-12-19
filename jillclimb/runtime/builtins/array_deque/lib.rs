//! ECMA-262 push, pop, shift and unshift on array-like objects.
#![no_std]

use core::pin::pin;

use jillclimb_array_copy::{Destination, Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

// Poll a range move and then its final writes in the caller. Nesting
// those poll frames can overflow a small stack even on a dense array.
macro_rules! apply {
    ($ready:expr, $host:expr, $budget:expr, $dest:expr, $args:expr) => {{
        'edit: {
            let mut destination = $dest;
            let mutation = match $ready {
                Err(fault) => break 'edit Err(fault),
                Ok(Initial::Step(step)) => break 'edit Ok(step),
                Ok(Initial::Mutate(mutation)) => mutation,
                // Unwind length reentry before fetching a removed value.
                Ok(Initial::Remove(removal)) => {
                    let mut first = Err(Fault::InvalidState);
                    pin!(receive(
                        pin!(removal.prepare($host, $budget, &mut destination)),
                        &mut first
                    ))
                    .await;
                    match first {
                        Err(fault) => break 'edit Err(fault),
                        Ok(Prepared::Step(step)) => break 'edit Ok(step),
                        Ok(Prepared::Mutate(mutation)) => mutation,
                    }
                }
            };
            let edit = match mutation {
                Mutation::Write(edit) => edit,
                Mutation::Move(moved, count) => {
                    if let Err(fault) = $budget.charge_fuel($host, 1).await {
                        break 'edit Err(fault);
                    }
                    let range = moved.plan(count, $args.len());
                    match pin!(range.begin_in($host, $budget, &mut destination)).await {
                        Err(fault) => break 'edit Err(fault),
                        Ok(Some(step)) => {
                            break 'edit Ok(
                                step.map_resume(|r| Phase::Continue(Pending::Move(moved, r)))
                            );
                        }
                        Ok(None) => moved.finish(),
                    }
                }
            };
            let mut result = Err(Fault::InvalidState);
            pin!(receive(
                pin!(edit.apply($host, $budget, destination, $args)),
                &mut result
            ))
            .await;
            result
        }
    }};
}

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Phase>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Push,
    Pop,
    Shift,
    Unshift,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_array_like::Arguments, Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Method, Receiver, jillclimb_array_length::Resume),
    Continue(Pending),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    First(PendingGetter<Removal>),
    Move(Move, jillclimb_array_copy::Resume),
    Write(PendingGetter<Edit>, jillclimb_array_write::Resume),
}

// Only a nonempty pop or shift can resume with a removed value. A
// pending getter never carries an arbitrary write or move continuation.
#[derive(Clone, Copy, Debug)]
struct Removal {
    object: ObjectId,
    length: Length,
    shift: bool,
}

impl Removal {
    const fn finish(self, result: Value) -> Mutation {
        let len = self.length.get();
        if self.shift && len > 0 {
            Mutation::Move(
                Move {
                    object: self.object,
                    length: self.length,
                    after: AfterMove::Shift(result),
                },
                len,
            )
        } else {
            Mutation::Write(Edit {
                object: self.object,
                length: self.length,
                result,
                next: Next::Delete,
            })
        }
    }
}

enum Initial {
    Step(Step),
    Remove(Removal),
    Mutate(Mutation),
}

impl Initial {
    fn new(object: ObjectId, method: Method, length: Length, items: usize) -> Option<Self> {
        let old = length.get();
        let (length, result, next) = match method {
            Method::Pop | Method::Shift if old == 0 => (length, Value::Undefined, Next::Length),
            Method::Pop | Method::Shift => {
                return Some(Self::Remove(Removal {
                    object,
                    length: Length::new(old.checked_sub(1)?)?,
                    shift: method == Method::Shift,
                }));
            }
            Method::Push | Method::Unshift => {
                let length = Length::new(old.checked_add(items)?)?;
                let next = if items == 0 {
                    Next::Length
                } else if method == Method::Push || old == 0 {
                    Next::Add {
                        start: old,
                        item: 0,
                    }
                } else {
                    return Some(Self::Mutate(Mutation::Move(
                        Move {
                            object,
                            length,
                            after: AfterMove::Unshift,
                        },
                        old,
                    )));
                };
                (length, Value::Number(length.number()), next)
            }
        };
        Some(Self::Mutate(Mutation::Write(Edit {
            object,
            length,
            result,
            next,
        })))
    }
}

impl Removal {
    async fn prepare<H>(
        self,
        host: &H,
        budget: &mut Budget,
        destination: &mut Destination<'_, '_, H>,
    ) -> Result<Prepared, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let removal = self;
        budget.charge_fuel(host, 1).await?;
        let index = if removal.shift {
            0
        } else {
            removal.length.get()
        };
        let fetched = pin!(jillclimb_array_read::get(
            host,
            budget,
            destination.heap(),
            &mut removal.object.into(),
            index
        ))
        .await;
        match fetched {
            Ok(CallStep::Complete(BuiltinStep::Return(value))) => {
                Ok(Prepared::Mutate(removal.finish(value)))
            }
            Ok(step) => destination
                .suspend(host, budget, step, removal)
                .map(|step| {
                    Prepared::Step(
                        step.map_resume(|(removal, ())| Phase::Continue(Pending::First(removal))),
                    )
                }),
            Err(fault) => Err(fault),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Edit {
    object: ObjectId,
    length: Length,
    result: Value,
    next: Next,
}

impl Edit {
    /// A setter resumes after its write. Removals and moves cannot recur.
    async fn apply<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        mut destination: Destination<'_, '_, H>,
        args: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            let heap = destination.heap();
            let len = self.length.get();
            let write = match self.next {
                Next::Add { start, item } => {
                    let Some(&argument) = args.get(item) else {
                        self.next = Next::Length;
                        continue;
                    };
                    self.next = Next::Add {
                        start,
                        item: item.checked_add(1).ok_or(Fault::Overflow)?,
                    };
                    Write::At(
                        start.checked_add(item).ok_or(Fault::Overflow)?,
                        Action::Set(argument),
                    )
                }
                Next::Delete => {
                    self.next = Next::Length;
                    Write::At(len, Action::Delete)
                }
                Next::Length => {
                    self.next = Next::Done;
                    Write::Length
                }
                Next::Done => {
                    if matches!(destination, Destination::Private(_)) {
                        budget.check(host)?;
                    }
                    return Ok(Step::Complete(BuiltinStep::Return(self.result)));
                }
            };
            let pending = match write {
                Write::At(target, action) => {
                    pin!(jillclimb_array_write::begin(
                        host,
                        budget,
                        heap,
                        self.object,
                        target,
                        action
                    ))
                    .await
                }
                Write::Length => {
                    pin!(jillclimb_array_write::length(
                        host,
                        budget,
                        heap,
                        self.object,
                        self.length
                    ))
                    .await
                }
            };
            match pending {
                Ok(Some(step)) => {
                    return destination.suspend(host, budget, step, self).map(|step| {
                        step.map_resume(|(edit, r)| Phase::Continue(Pending::Write(edit, r)))
                    });
                }
                Ok(None) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// The caller either supplies a fresh receiver or continues the exact
/// length inquiry issued for it. Both feed one cursor without nesting
/// a new edit under the original lookup's native poll frame.
enum Start {
    Receiver(Value),
    Length(Receiver, jillclimb_array_length::Resume, Value),
}

enum Write {
    At(usize, Action),
    Length,
}

// Only two transitions can follow a suspended range move. Shift
// returns the saved first element, unshift returns the new length.
#[derive(Clone, Copy, Debug)]
struct Move {
    object: ObjectId,
    length: Length,
    after: AfterMove,
}

impl Move {
    const fn plan(self, count: usize, argc: usize) -> Range {
        let (from, to, mode) = match self.after {
            AfterMove::Shift(_) => (1, 0, Mode::MoveForward),
            AfterMove::Unshift => (0, argc, Mode::MoveBackward),
        };
        Range {
            source: self.object,
            target: self.object,
            from,
            to,
            count,
            mode,
        }
    }

    fn finish(self) -> Edit {
        let (result, next) = match self.after {
            AfterMove::Shift(first) => (first, Next::Delete),
            AfterMove::Unshift => (
                Value::Number(self.length.number()),
                Next::Add { start: 0, item: 0 },
            ),
        };
        Edit {
            object: self.object,
            length: self.length,
            result,
            next,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum AfterMove {
    Shift(Value),
    Unshift,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Add { start: usize, item: usize },
    Delete,
    Length,
    Done,
}

enum Mutation {
    Move(Move, usize),
    Write(Edit),
}

enum Prepared {
    Step(Step),
    Mutate(Mutation),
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
    let step = pin!(edit(
        host,
        budget,
        heap,
        method,
        call.args,
        Start::Receiver(call.receiver)
    ))
    .await;
    let step = apply!(step, host, budget, Destination::Live(&mut *heap), call.args);
    step.and_then(|step| {
        step.try_map_resume(|next| {
            let frame = jillclimb_array_like::Arguments::capture(heap, call.args)?;
            Ok(Resume(frame, next))
        })
    })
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
    // Poll length conversion and edit reentry separately. Keeping their
    // poll frames nested can overflow even when a getter returns a number.
    let step = 'reply: {
        let (items, value) = match frame.reply(host, budget, heap, args, result).await {
            Err(fault) => break 'reply Err(fault),
            Ok(Err(reason)) => break 'reply Ok(CallStep::Complete(BuiltinStep::Throw(reason))),
            Ok(Ok(reply)) => reply,
        };
        if let Err(fault) = budget.charge_fuel(host, 1).await {
            break 'reply Err(fault);
        }
        let mut prepared = Err(Fault::InvalidState);
        match phase {
            Phase::Length(method, receiver, state) => {
                pin!(receive(
                    pin!(edit(
                        host,
                        budget,
                        heap,
                        method,
                        items,
                        Start::Length(receiver, state, value)
                    )),
                    &mut prepared
                ))
                .await
            }
            Phase::Continue(next) => {
                pin!(receive(
                    pin!(advance(host, budget, heap, next, value)),
                    &mut prepared
                ))
                .await
            }
        };
        apply!(prepared, host, budget, Destination::Live(&mut *heap), items)
    };
    step.map(|step| step.map_resume(|next| Resume(frame, next)))
}

// Share one reply slot between mutually exclusive polls. Otherwise
// unoptimized poll frames reserve space for each complete continuation.
async fn receive<F>(input: F, out: &mut F::Output)
where
    F: Future,
{
    *out = input.await;
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    phase: Pending,
    value: Value,
) -> Result<Initial, Fault<H::Error>>
where
    H: HeapHost,
{
    match phase {
        Pending::First(state) => {
            let removal = state.enter(heap)?;
            // Re-entering the first read still costs one edit iteration.
            budget.charge_fuel(host, 1).await?;
            budget.check(host)?;
            heap.check_value(value)?;
            Ok(Initial::Mutate(removal.finish(value)))
        }
        Pending::Move(state, next) => {
            let pending = pin!(next.resume(host, budget, heap, value)).await?;
            if let Some(step) = pending {
                return Ok(Initial::Step(
                    step.map_resume(|r| Phase::Continue(Pending::Move(state, r))),
                ));
            }
            Ok(Initial::Mutate(Mutation::Write(state.finish())))
        }
        Pending::Write(state, next) => {
            let state = state.enter(heap)?;
            if !next.accepted(value)? {
                return Ok(Initial::Step(TYPE_ERROR));
            }
            Ok(Initial::Mutate(Mutation::Write(state)))
        }
    }
}

async fn edit<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    args: &[Value],
    start: Start,
) -> Result<Initial, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut receiver;
    let step = match start {
        Start::Receiver(value) => {
            let Some(first) = Receiver::new(value) else {
                return Ok(Initial::Step(TYPE_ERROR));
            };
            receiver = first;
            pin!(jillclimb_array_length::of(
                host,
                budget,
                heap,
                &mut receiver
            ))
            .await
        }
        Start::Length(original, state, value) => {
            receiver = original;
            pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await
        }
    };
    let length = match step {
        Ok(jillclimb_array_length::Step::Length(length)) => length,
        Ok(jillclimb_array_length::Step::Invoke(next)) => {
            return Ok(Initial::Step(
                next.map_resume(|state| Phase::Length(method, receiver, state)),
            ));
        }
        Err(fault) => return Err(fault),
    };
    let source = receiver.value();
    if let Value::Object(object) = source {
        let Some(start) = Initial::new(object, method, length, args.len()) else {
            return Ok(Initial::Step(TYPE_ERROR));
        };
        return Ok(start);
    }
    pin!(private(host, budget, heap, source, method, length, args))
        .await
        .map(Initial::Step)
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
    if matches!(method, Method::Push | Method::Unshift)
        && length
            .get()
            .checked_add(args.len())
            .and_then(Length::new)
            .is_none()
    {
        return Ok(TYPE_ERROR);
    }
    // Array writes reserve their own key and slot. A private receiver can
    // roll back its prefix even if those writes grow the backing storage.
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let mut batch = heap.prefix_batch()?;
    let object = jillclimb_to_object::to_object_in(host, budget, &mut batch, source)?
        .ok_or(Fault::InvalidState)?;
    let edit = Initial::new(object, method, length, args.len()).ok_or(Fault::InvalidState)?;
    apply!(
        Ok(edit),
        host,
        budget,
        Destination::Private(&mut batch),
        args
    )
}
