//! Search and lazy match iteration with observable guest hooks.
//! Every guest call returns a flat continuation to the VM.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::RegExpMethod;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::RegExpAccess;
use jillclimb_regexp_index::Modes;
use jillclimb_regexp_steps::{Op, suspend};
use jillclimb_regexp_symbols::TextProtocol;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const ZERO: Value = Value::Number(0.0);

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Text(TextProtocol),
    Next,
}

impl Method {
    pub const fn select(method: RegExpMethod) -> Option<Self> {
        if let Some(protocol) = TextProtocol::from_method(method) {
            Some(Self::Text(protocol))
        } else if matches!(method, RegExpMethod::Next) {
            Some(Self::Next)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<After>);

#[derive(Clone, Copy, Debug)]
enum After {
    Input(Input, jillclimb_regexp_steps::Resume),
    Property(Then, jillclimb_regexp_steps::Resume),
    Exec(Then, jillclimb_regexp_exec::Resume),
    Species(Subject, jillclimb_regexp_species::Resume),
    Construct(Subject, Modes),
}

/// Convert the subject before entering the property and execution loop.
/// The native path needs no loop frame, even after a suspended conversion.
#[derive(Clone, Copy, Debug)]
struct Input {
    protocol: TextProtocol,
    receiver: ObjectId,
}

impl Input {
    async fn start<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
        after: Option<jillclimb_regexp_steps::Resume>,
        check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let step = if let Some(after) = after {
            pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await
        } else {
            budget.check(host)?;
            pin!(jillclimb_regexp_steps::begin(
                host,
                budget,
                heap,
                Op::Text(value)
            ))
            .await
        }?;
        let CallStep::Complete(BuiltinStep::Return(input)) = step else {
            return suspend(heap, step, Resume, |r| After::Input(self, r));
        };
        budget.check(host)?;
        let Self { protocol, receiver } = self;
        // Native search on a branded object keeps the original index intact.
        // Native matchAll stages all work in a batch. Neither has issued a
        // guest call or published an effect when it reports Unsupported.
        if matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
            let args = [input];
            let call = Call {
                receiver: Value::Object(receiver),
                new_target: None,
                args: &args,
            };
            let outcome = pin!(jillclimb_regexp_symbols::call(
                host,
                budget,
                heap,
                protocol.method(),
                call
            ))
            .await;
            match outcome {
                Err(Fault::Unsupported) => budget.check(host)?,
                result => return Ok(CallStep::Complete(result?)),
            }
        }
        let subject = Subject { receiver, input };
        match protocol {
            TextProtocol::Search => {
                let action = Action::Get(Op::LastIndex(receiver), Then::Previous(subject));
                pin!(drive(host, budget, heap, action)).await
            }
            TextProtocol::MatchAll => {
                let step = pin!(jillclimb_regexp_species::begin_with(
                    host, budget, heap, receiver, check
                ))
                .await?;
                selected(heap, subject, step)
            }
        }
    }
}

/// The input has already undergone all observable string conversions.
#[derive(Clone, Copy, Debug)]
struct Subject {
    receiver: ObjectId,
    input: Value,
}

#[derive(Clone, Copy, Debug)]
enum Then {
    Previous(Subject),
    Reset(Subject, Value),
    Searched(ObjectId, Value),
    Current(ObjectId, Value, Option<ObjectId>),
    Restored(Option<ObjectId>),
    Index,
    Copy(Subject, Modes),
    Copied(Subject, Modes),
    Matched(ObjectId),
    Whole(ObjectId, ObjectId),
    Move(ObjectId, ObjectId),
    Advanced(ObjectId, ObjectId),
}

enum Action {
    Call(CallStep<Resume>),
    Get(Op, Then),
    Exec(Subject, Then),
    Create(Subject, Modes, Option<Value>),
    Advance(ObjectId, ObjectId, Value),
    Yield(ObjectId, Option<ObjectId>),
    Return(Value),
}

impl Action {
    const fn position(matched: Option<ObjectId>) -> Self {
        if let Some(id) = matched {
            Self::Get(Op::Index(id), Then::Index)
        } else {
            Self::Return(Value::Number(-1.0))
        }
    }
}

impl Then {
    /// Both new and resumed operations can complete here or park another call.
    fn handle<H, R>(
        self,
        heap: &mut Heap<H>,
        result: Result<CallStep<R>, Fault<H::Error>>,
        after: impl FnOnce(Self, R) -> After,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
        R: Copy,
    {
        let step = result?;
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            self.receive(heap, value)
        } else {
            Ok(Action::Call(suspend(heap, step, Resume, |r| {
                after(self, r)
            })?))
        }
    }

    fn receive<H>(self, heap: &Heap<H>, value: Value) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self {
            Self::Previous(subject) => {
                if value.same_value(ZERO) {
                    Action::Exec(subject, Self::Searched(subject.receiver, value))
                } else {
                    Action::Get(
                        Op::SetIndex(subject.receiver, ZERO),
                        Self::Reset(subject, value),
                    )
                }
            }
            Self::Reset(subject, previous) => {
                Action::Exec(subject, Self::Searched(subject.receiver, previous))
            }
            Self::Searched(receiver, previous) => {
                let matched = match_result(value)?;
                Action::Get(
                    Op::LastIndex(receiver),
                    Self::Current(receiver, previous, matched),
                )
            }
            Self::Current(receiver, previous, matched) => {
                if value.same_value(previous) {
                    Action::position(matched)
                } else {
                    Action::Get(Op::SetIndex(receiver, previous), Self::Restored(matched))
                }
            }
            Self::Restored(matched) => Action::position(matched),
            Self::Index => Action::Return(value),
            Self::Copy(subject, modes) => Action::Create(subject, modes, Some(value)),
            Self::Copied(subject, modes) => Action::Create(subject, modes, None),
            Self::Matched(id) => {
                let matched = match_result(value)?;
                let ObjectKind::RegExpStringIterator { global, .. } = heap.kind(id)? else {
                    return Err(Fault::InvalidState);
                };
                if global && let Some(hit) = matched {
                    Action::Get(Op::WholeText(hit), Self::Whole(id, hit))
                } else {
                    Action::Yield(id, matched)
                }
            }
            Self::Whole(id, hit) => {
                if let Value::String(text) = value
                    && heap.string(text)?.is_empty()
                {
                    let ObjectKind::RegExpStringIterator { regexp, .. } = heap.kind(id)? else {
                        return Err(Fault::InvalidState);
                    };
                    Action::Get(Op::LastLength(regexp), Self::Move(id, hit))
                } else {
                    Action::Yield(id, Some(hit))
                }
            }
            Self::Move(id, hit) => Action::Advance(id, hit, value),
            Self::Advanced(id, hit) => Action::Yield(id, Some(hit)),
        })
    }
}

fn selected<H>(
    heap: &mut Heap<H>,
    subject: Subject,
    step: jillclimb_regexp_species::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match step {
        jillclimb_regexp_species::Step::Ready(request) => {
            let next = heap.suspend_getter(After::Construct(subject, request.modes))?;
            Ok(request.forward(Resume(next)))
        }
        jillclimb_regexp_species::Step::Other(step) => {
            suspend(heap, step, Resume, |after| After::Species(subject, after))
        }
    }
}

const fn match_result<E>(value: Value) -> Result<Option<ObjectId>, Fault<E>> {
    if let Value::Object(id) = value {
        Ok(Some(id))
    } else if matches!(value, Value::Null) {
        Ok(None)
    } else {
        Err(Fault::InvalidState)
    }
}

/// Reject primitive receivers before any subject conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let Value::Object(receiver) = call.receiver else {
        let Method::Text(protocol) = method else {
            return Ok(CallStep::Complete(TYPE_ERROR));
        };
        let error = pin!(jillclimb_regexp_symbols::primitive_receiver(
            host,
            budget,
            heap,
            protocol.method()
        ))
        .await?;
        return Ok(CallStep::Complete(error));
    };
    if let Method::Text(protocol) = method {
        let input = Input { protocol, receiver };
        return pin!(input.start(host, budget, heap, call.arg(0), None, check)).await;
    }
    let outcome = pin!(jillclimb_regexp_iterator::next(
        host, budget, heap, receiver
    ))
    .await;
    match outcome {
        Err(Fault::Unsupported) => (),
        result => return Ok(CallStep::Complete(result?)),
    }
    let ObjectKind::RegExpStringIterator { regexp, input, .. } = heap.kind(receiver)? else {
        return Err(Fault::InvalidState);
    };
    let subject = Subject {
        receiver: regexp,
        input: Value::String(input),
    };
    let action = Action::Exec(subject, Then::Matched(receiver));
    pin!(drive(host, budget, heap, action)).await
}

/// An abrupt guest completion bypasses all remaining protocol steps.
/// In particular search must not restore the old index if exec throws.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let after = state.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(error)));
        }
    };
    heap.check_value(value)?;
    let action = match after {
        After::Input(input, after) => {
            return pin!(input.start(host, budget, heap, value, Some(after), check)).await;
        }
        After::Property(then, after) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await;
            then.handle(heap, step, After::Property)
        }
        After::Exec(then, after) => {
            let step = pin!(jillclimb_regexp_exec::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await;
            then.handle(heap, step, After::Exec)
        }
        After::Species(subject, after) => {
            let step = pin!(jillclimb_regexp_species::resume_with(
                host,
                budget,
                heap,
                after,
                Ok(value),
                &check
            ))
            .await?;
            return selected(heap, subject, step);
        }
        After::Construct(subject, modes) => {
            let Value::Object(receiver) = value else {
                return Err(Fault::InvalidState);
            };
            let target = Subject {
                receiver,
                ..subject
            };
            Ok(Action::Get(
                Op::LastLength(subject.receiver),
                Then::Copy(target, modes),
            ))
        }
    }?;
    pin!(drive(host, budget, heap, action)).await
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    loop {
        if !matches!(action, Action::Call(_)) {
            budget.check(host)?;
        }
        action = match action {
            Action::Call(step) => return Ok(step),
            Action::Get(op, then) => {
                let step = pin!(jillclimb_regexp_steps::begin(host, budget, heap, op)).await;
                then.handle(heap, step, After::Property)
            }
            Action::Exec(subject, then) => {
                let step = pin!(jillclimb_regexp_exec::begin_primitive(
                    host,
                    budget,
                    heap,
                    subject.receiver,
                    subject.input
                ))
                .await;
                then.handle(heap, step, After::Exec)
            }
            Action::Create(subject, modes, copy) => {
                return pin!(publish(host, budget, heap, subject, modes, copy)).await;
            }
            Action::Advance(id, hit, position) => {
                return pin!(advance(host, budget, heap, id, hit, position)).await;
            }
            Action::Yield(id, result) => {
                let outcome = pin!(jillclimb_regexp_iterator::yield_match(
                    host, budget, heap, id, result
                ))
                .await?;
                return Ok(CallStep::Complete(outcome));
            }
            Action::Return(value) => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
        }?;
    }
}

async fn publish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    subject: Subject,
    modes: Modes,
    copy: Option<Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let text = Text::new(subject.input)?.ok_or(Fault::InvalidState)?;
    let (slots, units) = if matches!(subject.input, Value::String(_)) {
        (1, 0)
    } else {
        (2, text.units(heap.strings()?)?.len())
    };
    let stage = |budget: &mut Budget, heap: &mut Heap<H>| {
        let input = text.intern(host, budget, heap)?;
        let id =
            jillclimb_regexp_species::install(host, budget, heap, subject.receiver, input, modes)?;
        Ok(Value::Object(id))
    };
    if let Some(value) = copy {
        let step = pin!(jillclimb_regexp_steps::assign_with(
            host,
            budget,
            heap,
            subject.receiver,
            value,
            (slots, units),
            stage
        ))
        .await?;
        let then = Then::Copied(subject, modes);
        return suspend(heap, step, Resume, |r| After::Property(then, r));
    }
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let id = stage(budget, &mut batch)?;
    budget.check(host)?;
    batch.commit();
    Ok(CallStep::Complete(BuiltinStep::Return(id)))
}

/// An empty global match must leave the iterator's done bit alone even
/// after re-entry. Stage the yielded object with the index update.
async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    hit: ObjectId,
    position: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::RegExpStringIterator {
        regexp,
        input,
        unicode,
        global: true,
        ..
    } = heap.kind(id)?
    else {
        return Err(Fault::InvalidState);
    };
    let Value::Number(number) = position else {
        return Err(Fault::InvalidState);
    };
    let value = jillclimb_regexp_steps::next_index(heap.string(input)?, unicode, number)?;
    let step = pin!(jillclimb_regexp_steps::assign_with(
        host,
        budget,
        heap,
        regexp,
        value,
        (
            jillclimb_iterator_result::SLOTS,
            jillclimb_iterator_result::UNITS
        ),
        |budget, heap| {
            let id =
                jillclimb_iterator_result::create(host, budget, heap, Value::Object(hit), false)?;
            Ok(Value::Object(id))
        }
    ))
    .await?;
    suspend(heap, step, Resume, |r| {
        After::Property(Then::Advanced(id, hit), r)
    })
}
