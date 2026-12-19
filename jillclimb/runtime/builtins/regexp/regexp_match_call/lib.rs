//! Observable `RegExp` matching. Unpublished whole matches live in the
//! native guest frame while exec and property access can call guest code.

#![no_std]

use core::ops::ControlFlow;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::RegExpAccess;
use jillclimb_regexp_index::Modes;
use jillclimb_regexp_result::List;
use jillclimb_regexp_steps::{Op, suspend};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<After>);

#[derive(Clone, Copy, Debug)]
enum After {
    Property(Then, jillclimb_regexp_steps::Resume),
    Exec(Scan, jillclimb_regexp_exec::Resume),
    Grow(Scan, Value),
}

#[derive(Clone, Copy, Debug)]
struct Subject {
    receiver: ObjectId,
    input: Value,
}

impl Subject {
    fn flags<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match jillclimb_regexp_get::native_flags(host, budget, heap, self.receiver) {
            Ok(Some(text)) => {
                let modes = Modes::scan(host, budget, text.units()?)?;
                Ok(Action::Start(self, modes))
            }
            Ok(None) => Ok(Action::Complete(TYPE_ERROR)),
            Err(Fault::Unsupported) => {
                Ok(Action::Get(Op::FlagsText(self.receiver), Then::Flags(self)))
            }
            Err(fault) => Err(fault),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    subject: Subject,
    count: usize,
    modes: Modes,
}

impl Scan {
    const fn received<E>(self, result: Value) -> Result<Action, Fault<E>> {
        if !self.modes.global {
            return Ok(Action::Complete(BuiltinStep::Return(result)));
        }
        if let Value::Object(id) = result {
            Ok(Action::Get(Op::WholeText(id), Then::Whole(self)))
        } else if matches!(result, Value::Null) {
            Ok(if self.count == 0 {
                Action::Complete(BuiltinStep::Return(Value::Null))
            } else {
                Action::Finish(self)
            })
        } else {
            Err(Fault::InvalidState)
        }
    }

    fn slots<E>(self) -> Result<usize, Fault<E>> {
        let next = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        u32::try_from(next).map_err(|_| Fault::Overflow)?;
        Ok(next)
    }

    /// The measured prefix contains only primitives. No property read,
    /// object coercion or other guest effect occurs during either pass.
    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prefix = registers.get(..self.count).ok_or(Fault::Capacity)?;
        let mut size = List::primitive(heap, self.subject.input)?.ok_or(Fault::InvalidState)?;
        let mut count = size.count(heap)?;
        for &text in prefix {
            pin!(count.append_text(host, budget, text)).await?;
        }
        pin!(size.reserve(host, budget, heap)).await?;
        let mut writer = size.write(host, budget, heap)?;
        for &text in prefix {
            pin!(writer.pass().append_text(host, budget, text)).await?;
        }
        let (batch, id) = writer.finish()?;
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }
}

#[derive(Clone, Copy, Debug)]
enum Then {
    Input(ObjectId),
    Flags(Subject),
    Ready(Scan),
    Whole(Scan),
    Advance(Scan),
}

impl Then {
    const fn count(self) -> usize {
        match self {
            Self::Input(_) | Self::Flags(_) => 0,
            Self::Ready(scan) | Self::Whole(scan) | Self::Advance(scan) => scan.count,
        }
    }

    fn receive<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Input(receiver) => {
                let subject = Subject {
                    receiver,
                    input: value,
                };
                subject.flags(host, budget, heap)
            }
            Self::Flags(subject) => {
                let flags = Text::new(value)?.ok_or(Fault::InvalidState)?;
                let modes = Modes::scan(host, budget, flags.units(heap.strings()?)?)?;
                Ok(Action::Start(subject, modes))
            }
            Self::Ready(scan) => Ok(Action::Exec(scan)),
            Self::Whole(scan) => Ok(Action::Append(scan, value)),
            Self::Advance(scan) => {
                let Value::Number(position) = value else {
                    return Err(Fault::InvalidState);
                };
                let text = Text::new(scan.subject.input)?.ok_or(Fault::InvalidState)?;
                let next = jillclimb_regexp_steps::next_index(
                    text.units(heap.strings()?)?,
                    scan.modes.unicode,
                    position,
                )?;
                Ok(Action::Get(
                    Op::SetIndex(scan.subject.receiver, next),
                    Self::Ready(scan),
                ))
            }
        }
    }
}

enum Action {
    Get(Op, Then),
    Start(Subject, Modes),
    Exec(Scan),
    Append(Scan, Value),
    Finish(Scan),
    Complete(BuiltinStep),
}

/// The subject conversion precedes reading flags, even for a non-global
/// custom matcher. A primitive receiver is rejected before either read.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    }
    let Value::Object(receiver) = call.receiver else {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    };
    let action = Action::Get(Op::Text(call.arg(0)), Then::Input(receiver));
    pin!(drive(host, budget, heap, &mut [], action)).await
}

/// Register growth supplies the checked prefix and a new slot. Guest
/// resumptions never repeat earlier lookups, calls or conversions.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    state: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let action = match pin!(receive(host, budget, heap, registers.len(), state, result)).await? {
        ControlFlow::Break(step) => return Ok(step),
        ControlFlow::Continue(action) => action,
    };
    pin!(drive(host, budget, heap, registers, action)).await
}

async fn receive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    capacity: usize,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<ControlFlow<WorkStep<Resume>, Action>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let saved = state.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let required = match saved {
        After::Property(then, _) => then.count(),
        After::Exec(scan, _) => scan.count,
        After::Grow(scan, _) => {
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            scan.slots()?
        }
    };
    if capacity < required {
        return Err(Fault::Capacity);
    }
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(ControlFlow::Break(WorkStep::Run(CallStep::Complete(
            BuiltinStep::Throw(value),
        ))));
    }
    match saved {
        After::Property(then, after) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await?;
            finish_property(host, budget, heap, then, step)
        }
        After::Exec(scan, after) => {
            let step = pin!(jillclimb_regexp_exec::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await?;
            finish_exec(heap, scan, step)
        }
        After::Grow(scan, text) => Ok(ControlFlow::Continue(Action::Append(scan, text))),
    }
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    mut action: Action,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Get(op, then) => {
                let step = pin!(jillclimb_regexp_steps::begin(host, budget, heap, op)).await?;
                match finish_property(host, budget, heap, then, step)? {
                    ControlFlow::Break(step) => return Ok(step),
                    ControlFlow::Continue(action) => action,
                }
            }
            Action::Start(subject, modes) => {
                let scan = Scan {
                    subject,
                    count: 0,
                    modes,
                };
                if modes.global {
                    // Native collection has no effects before a fallback.
                    // The flags must never be read a second time.
                    let outcome = pin!(jillclimb_regexp_symbols::collect(
                        host,
                        budget,
                        heap,
                        subject.receiver,
                        subject.input,
                        modes.unicode
                    ))
                    .await;
                    match outcome {
                        Err(Fault::Unsupported) => (),
                        result => return Ok(WorkStep::Run(CallStep::Complete(result?))),
                    }
                    Action::Get(
                        Op::SetIndex(subject.receiver, Value::Number(0.0)),
                        Then::Ready(scan),
                    )
                } else {
                    Action::Exec(scan)
                }
            }
            Action::Exec(scan) => {
                let step = pin!(jillclimb_regexp_exec::begin_primitive(
                    host,
                    budget,
                    heap,
                    scan.subject.receiver,
                    scan.subject.input
                ))
                .await?;
                match finish_exec(heap, scan, step)? {
                    ControlFlow::Break(step) => return Ok(step),
                    ControlFlow::Continue(action) => action,
                }
            }
            Action::Append(mut scan, text) => {
                let slots = scan.slots()?;
                let Some(slot) = registers.get_mut(scan.count) else {
                    return Ok(WorkStep::Prepare {
                        slots,
                        resume: Resume(heap.suspend_getter(After::Grow(scan, text))?),
                    });
                };
                *slot = text;
                scan.count = slots;
                if let Value::String(id) = text
                    && heap.string(id)?.is_empty()
                {
                    Action::Get(Op::LastLength(scan.subject.receiver), Then::Advance(scan))
                } else {
                    Action::Exec(scan)
                }
            }
            Action::Finish(scan) => {
                let id = pin!(scan.publish(host, budget, heap, registers)).await?;
                return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                    Value::Object(id),
                ))));
            }
            Action::Complete(step) => return Ok(WorkStep::Run(CallStep::Complete(step))),
        };
    }
}

fn finish_property<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    then: Then,
    step: CallStep<jillclimb_regexp_steps::Resume>,
) -> Result<ControlFlow<WorkStep<Resume>, Action>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        return Ok(ControlFlow::Continue(
            then.receive(host, budget, heap, value)?,
        ));
    }
    let step = suspend(heap, step, Resume, |r| After::Property(then, r))?;
    Ok(ControlFlow::Break(WorkStep::Run(step)))
}

fn finish_exec<H>(
    heap: &mut Heap<H>,
    scan: Scan,
    step: CallStep<jillclimb_regexp_exec::Resume>,
) -> Result<ControlFlow<WorkStep<Resume>, Action>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        return Ok(ControlFlow::Continue(scan.received(value)?));
    }
    let step = suspend(heap, step, Resume, |r| After::Exec(scan, r))?;
    Ok(ControlFlow::Break(WorkStep::Run(step)))
}
