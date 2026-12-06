//! Search and lazy match iteration with observable guest hooks.
//! Every guest call returns a flat continuation to the VM.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::RegExpMethod;
use policy::{Budget, Fault, Resource};
use regexp_exec::MatchHost;
use regexp_index::Modes;
use regexp_steps::Op;
use value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const ZERO: Value = Value::Number(0.0);

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Property(Then, regexp_steps::Resume),
    Exec(Then, regexp_exec::Resume),
    Species(Subject, regexp_species::Resume),
    Construct(Subject, Modes),
}

/// The input has already undergone all observable string conversions.
#[derive(Clone, Copy, Debug)]
struct Subject {
    receiver: ObjectId,
    input: Value,
}

#[derive(Clone, Copy, Debug)]
enum Then {
    Input(RegExpMethod, ObjectId),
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
    Get(Op, Then),
    Exec(Subject, Then),
    Input(RegExpMethod, Subject),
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
    fn receive<H>(self, heap: &Heap<H>, value: Value) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self {
            Self::Input(method, receiver) => Action::Input(
                method,
                Subject {
                    receiver,
                    input: value,
                },
            ),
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

fn selected(subject: Subject, step: regexp_species::Step) -> CallStep<Resume> {
    match step {
        regexp_species::Step::Ready(request) => {
            request.forward(Resume(After::Construct(subject, request.modes)))
        }
        regexp_species::Step::Other(step) => {
            step.map_resume(|after| Resume(After::Species(subject, after)))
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
    method: RegExpMethod,
    call: Call<'_>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let Value::Object(receiver) = call.receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let action = if method == RegExpMethod::Next {
        let outcome = pin!(regexp_iterator::next(host, budget, heap, receiver)).await;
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
        Action::Exec(subject, Then::Matched(receiver))
    } else if matches!(method, RegExpMethod::Search | RegExpMethod::MatchAll) {
        Action::Get(Op::Text(call.arg(0)), Then::Input(method, receiver))
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(drive(host, budget, heap, action, check)).await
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
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(error)));
        }
    };
    heap.check_value(value)?;
    let action = match state.0 {
        After::Property(then, after) => {
            let step = pin!(regexp_steps::resume(host, budget, heap, after, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(After::Property(then, r))));
            };
            then.receive(heap, value)?
        }
        After::Exec(then, after) => {
            let step = pin!(regexp_exec::resume(host, budget, heap, after, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|r| Resume(After::Exec(then, r))));
            };
            then.receive(heap, value)?
        }
        After::Species(subject, after) => {
            let step = pin!(regexp_species::resume_with(
                host,
                budget,
                heap,
                after,
                Ok(value),
                &check
            ))
            .await?;
            return Ok(selected(subject, step));
        }
        After::Construct(subject, modes) => {
            let Value::Object(receiver) = value else {
                return Err(Fault::InvalidState);
            };
            let target = Subject {
                receiver,
                ..subject
            };
            Action::Get(Op::LastLength(subject.receiver), Then::Copy(target, modes))
        }
    };
    pin!(drive(host, budget, heap, action, check)).await
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut action: Action,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    loop {
        budget.check(host)?;
        action = match action {
            Action::Get(op, then) => {
                let step = pin!(regexp_steps::begin(host, budget, heap, op)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|r| Resume(After::Property(then, r))));
                };
                then.receive(heap, value)?
            }
            Action::Exec(subject, then) => {
                let step = pin!(regexp_exec::begin_primitive(
                    host,
                    budget,
                    heap,
                    subject.receiver,
                    subject.input
                ))
                .await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|r| Resume(After::Exec(then, r))));
                };
                then.receive(heap, value)?
            }
            Action::Input(method, subject) => {
                if let Some(step) = pin!(start(host, budget, heap, method, subject, &check)).await?
                {
                    return Ok(step);
                }
                Action::Get(Op::LastIndex(subject.receiver), Then::Previous(subject))
            }
            Action::Create(subject, modes, copy) => {
                return pin!(publish(host, budget, heap, subject, modes, copy)).await;
            }
            Action::Advance(id, hit, position) => {
                return pin!(advance(host, budget, heap, id, hit, position)).await;
            }
            Action::Yield(id, result) => {
                let outcome =
                    pin!(regexp_iterator::yield_match(host, budget, heap, id, result)).await?;
                return Ok(CallStep::Complete(outcome));
            }
            Action::Return(value) => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
        };
    }
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    subject: Subject,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    // Native search on a branded object keeps the original index intact.
    // Native matchAll stages all work in a batch. Neither has issued a
    // guest call or published an effect when it reports Unsupported.
    let Subject { receiver, input } = subject;
    if matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        let args = [input];
        let call = Call {
            receiver: Value::Object(receiver),
            new_target: None,
            args: &args,
        };
        let outcome = pin!(regexp_symbols::call(host, budget, heap, method, call)).await;
        match outcome {
            Err(Fault::Unsupported) => budget.check(host)?,
            result => return Ok(Some(CallStep::Complete(result?))),
        }
    }
    if method == RegExpMethod::Search {
        Ok(None)
    } else {
        let step = pin!(regexp_species::begin_with(
            host, budget, heap, receiver, check
        ))
        .await?;
        Ok(Some(selected(subject, step)))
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
        let id = regexp_iterator::install(host, budget, heap, subject.receiver, input, modes)?;
        Ok(Value::Object(id))
    };
    if let Some(value) = copy {
        let step = pin!(regexp_steps::assign_with(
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
        return Ok(step.map_resume(|r| Resume(After::Property(then, r))));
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
    let value = regexp_steps::next_index(heap.string(input)?, unicode, number)?;
    let step = pin!(regexp_steps::assign_with(
        host,
        budget,
        heap,
        regexp,
        value,
        (iterator_result::SLOTS, iterator_result::UNITS),
        |budget, heap| {
            let id = iterator_result::create(host, budget, heap, Value::Object(hit), false)?;
            Ok(Value::Object(id))
        }
    ))
    .await?;
    Ok(step.map_resume(|r| Resume(After::Property(Then::Advanced(id, hit), r))))
}
