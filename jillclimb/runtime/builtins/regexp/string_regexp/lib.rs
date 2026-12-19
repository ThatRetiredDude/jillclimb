//! String pattern methods. Preserve the receiver until symbol dispatch
//! finishes and suspend at every guest getter, conversion and invocation.

#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, StringMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp_index::Modes;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const HOOKS: [(StringMethod, WellKnownSymbol); 6] = [
    (StringMethod::Match, WellKnownSymbol::Match),
    (StringMethod::MatchAll, WellKnownSymbol::MatchAll),
    (StringMethod::Search, WellKnownSymbol::Search),
    (StringMethod::Replace, WellKnownSymbol::Replace),
    (StringMethod::ReplaceAll, WellKnownSymbol::Replace),
    (StringMethod::Split, WellKnownSymbol::Split),
];

const TYPE_ERROR: Action = Action::Done(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    method: StringMethod,
    pending: PendingGetter<(After, Operands)>,
}

impl Resume {
    pub const fn method(self) -> StringMethod {
        self.method
    }

    /// The ordinary string algorithm needs the same operands if no hook applies.
    pub fn operands<H>(self, heap: &Heap<H>) -> Result<(Value, [Value; 2]), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (_, call) = self.pending.enter(heap)?;
        Ok((call.receiver, [call.pattern, call.extra]))
    }
}

#[derive(Clone, Copy, Debug)]
struct Operands {
    receiver: Value,
    pattern: Value,
    extra: Value,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get(ObjectId, Property),
    Convert(Input, jillclimb_text_primitive::Resume),
    Created(StringId),
    Called,
}

#[derive(Clone, Copy, Debug)]
enum Property {
    IsRegExp,
    Flags,
    // Invoke on a newly created RegExp requires a callable method and uses
    // the converted subject. The user's optional hook gets the raw receiver.
    Hook(Option<StringId>),
}

impl Property {
    async fn get<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        method: StringMethod,
        call: Operands,
        object: ObjectId,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = match self {
            Self::Flags => {
                pin!(jillclimb_proxy_trap::read_named(
                    host,
                    budget,
                    heap,
                    object,
                    &b"flags".map(u16::from)
                ))
                .await?
            }
            Self::IsRegExp | Self::Hook(_) => {
                let symbol = if matches!(self, Self::IsRegExp) {
                    WellKnownSymbol::Match
                } else {
                    let (_, symbol) = HOOKS
                        .into_iter()
                        .find(|&(candidate, _)| method == candidate)
                        .ok_or(Fault::InvalidState)?;
                    symbol
                };
                let key = PropertyKey::Symbol(heap.well_known(symbol)?);
                jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    object,
                    key,
                    Value::Object(object),
                )?
            }
        };
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            return self.received(heap, method, call, object, value);
        }
        Ok(Action::Done(step.map_resume(|()| After::Get(object, self))))
    }

    fn received<H>(
        self,
        heap: &Heap<H>,
        method: StringMethod,
        call: Operands,
        object: ObjectId,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::IsRegExp => {
                let is_regexp = if matches!(value, Value::Undefined) {
                    matches!(heap.kind(object)?, ObjectKind::RegExp { .. })
                } else {
                    jillclimb_coerce::to_boolean(heap, value)?
                };
                if rejects_regexp(method) {
                    Ok(if is_regexp {
                        TYPE_ERROR
                    } else {
                        Action::Fallback
                    })
                } else if is_regexp {
                    Ok(Action::Get(object, Self::Flags))
                } else {
                    Ok(Action::Get(object, Self::Hook(None)))
                }
            }
            Self::Flags => {
                if matches!(value, Value::Undefined | Value::Null) {
                    Ok(TYPE_ERROR)
                } else {
                    Ok(Action::Convert(Input::Flags(object), value))
                }
            }
            Self::Hook(subject) => {
                if subject.is_none() && matches!(value, Value::Undefined | Value::Null) {
                    return Ok(Action::without_hook(method, call));
                }
                let Value::Object(callee) = value else {
                    return Ok(TYPE_ERROR);
                };
                if !heap.kind(callee)?.is_callable() {
                    return Ok(TYPE_ERROR);
                }
                let subject = subject.map_or(call.receiver, Value::String);
                let args = if matches!(
                    method,
                    StringMethod::Replace | StringMethod::ReplaceAll | StringMethod::Split
                ) {
                    Arguments::Two([subject, call.extra])
                } else {
                    Arguments::One(subject)
                };
                Ok(Action::Done(CallStep::Call {
                    callee,
                    receiver: Value::Object(object),
                    args,
                    resume: After::Called,
                }))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Flags(ObjectId),
    Subject,
    Pattern(Value),
}

impl Input {
    fn converted(self, step: CallStep<jillclimb_text_primitive::Resume>) -> Action {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Action::Text(self, value)
        } else {
            Action::Done(step.map_resume(|resume| After::Convert(self, resume)))
        }
    }
}

enum Action {
    Get(ObjectId, Property),
    Convert(Input, Value),
    Text(Input, Value),
    Create(Value, Option<Value>),
    Done(CallStep<After>),
    Fallback,
}

impl Action {
    const fn without_hook(method: StringMethod, call: Operands) -> Self {
        if matches!(
            method,
            StringMethod::Match | StringMethod::MatchAll | StringMethod::Search
        ) {
            Self::Convert(Input::Subject, call.receiver)
        } else {
            Self::Fallback
        }
    }
}

const fn rejects_regexp(method: StringMethod) -> bool {
    matches!(
        method,
        StringMethod::Includes | StringMethod::StartsWith | StringMethod::EndsWith
    )
}

/// For includes/startsWith/endsWith the caller has already converted the
/// subject. On all other paths it must still be the original receiver.
/// None hands control back to the ordinary string algorithm.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let reject = rejects_regexp(method);
    if !reject && !HOOKS.iter().any(|&(candidate, _)| candidate == method) {
        return Err(Fault::InvalidState);
    }
    let constructing = call.new_target.is_some();
    let call = Operands {
        receiver: call.receiver,
        pattern: call.arg(0),
        extra: call.arg(1),
    };
    let action = if constructing || matches!(call.receiver, Value::Null | Value::Undefined) {
        TYPE_ERROR
    } else if let Value::Object(object) = call.pattern {
        let property =
            if reject || matches!(method, StringMethod::ReplaceAll | StringMethod::MatchAll) {
                Property::IsRegExp
            } else {
                Property::Hook(None)
            };
        Action::Get(object, property)
    } else {
        Action::without_hook(method, call)
    };
    pin!(drive(host, budget, heap, method, call, action)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (after, call) = resume.pending.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(Some(CallStep::Complete(BuiltinStep::Throw(error)))),
    };
    let method = resume.method;
    let action = match after {
        After::Get(object, property) => property.received(heap, method, call, object, value)?,
        After::Convert(input, pending) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            input.converted(step)
        }
        After::Created(subject) => {
            let Value::Object(id) = value else {
                return Err(Fault::InvalidState);
            };
            Action::Get(id, Property::Hook(Some(subject)))
        }
        After::Called => return Ok(Some(CallStep::Complete(BuiltinStep::Return(value)))),
    };
    pin!(drive(host, budget, heap, method, call, action)).await
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Operands,
    mut action: Action,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Get(object, property) => {
                pin!(property.get(host, budget, heap, method, call, object)).await?
            }
            Action::Convert(input, value) => {
                let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
                input.converted(step)
            }
            Action::Text(Input::Flags(object), value) => {
                let Some(flags) = jillclimb_coerce::Text::new(value)? else {
                    return Ok(Some(CallStep::Complete(BuiltinStep::Error(
                        ErrorKind::Type,
                    ))));
                };
                if Modes::scan(host, budget, flags.units(heap.strings()?)?)?.global {
                    Action::Get(object, Property::Hook(None))
                } else {
                    TYPE_ERROR
                }
            }
            Action::Text(Input::Subject, value) => {
                if jillclimb_coerce::Text::new(value)?.is_none() {
                    TYPE_ERROR
                } else if matches!(call.pattern, Value::Undefined) {
                    Action::Create(value, None)
                } else {
                    Action::Convert(Input::Pattern(value), call.pattern)
                }
            }
            Action::Text(Input::Pattern(subject), value) => Action::Create(subject, Some(value)),
            Action::Create(subject, pattern) => {
                let step = pin!(create(host, budget, heap, method, subject, pattern)).await?;
                return suspend(heap, method, call, step);
            }
            Action::Done(step) => return suspend(heap, method, call, step),
            Action::Fallback => return Ok(None),
        };
    }
}

fn suspend<H>(
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Operands,
    step: CallStep<After>,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    step.try_map_resume(|after| {
        Ok(Resume {
            method,
            pending: heap.suspend_getter((after, call))?,
        })
    })
    .map(Some)
}

/// Preserve spellings across all guest conversions. Stage any new
/// constructor arguments together before exposing them to the VM.
async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    subject: Value,
    pattern: Option<Value>,
) -> Result<CallStep<After>, Fault<H::Error>>
where
    H: HeapHost,
{
    let constructor = heap.intrinsic(Intrinsic::RegExp)?;
    let subject = jillclimb_coerce::Text::new(subject)?.ok_or(Fault::InvalidState)?;
    let pattern = if let Some(value) = pattern {
        let Some(text) = jillclimb_coerce::Text::new(value)? else {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        };
        Some(text)
    } else {
        None
    };
    let global = method == StringMethod::MatchAll;
    let mut slots = usize::from(global);
    let mut units = usize::from(global);
    for text in [Some(&subject), pattern.as_ref()].into_iter().flatten() {
        if let Some(inline) = text.inline() {
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            units = units.checked_add(inline.len()).ok_or(Fault::Overflow)?;
        }
    }
    if slots != 0 {
        pin!(heap.reserve(host, budget, slots, units)).await?;
    }
    let mut batch = heap.batch();
    let subject = subject.intern(host, budget, &mut batch)?;
    let pattern = if let Some(text) = pattern {
        Value::String(text.intern(host, budget, &mut batch)?)
    } else {
        Value::Undefined
    };
    let flags = if global {
        Value::String(batch.intern(host, budget, &[u16::from(b'g')])?)
    } else {
        Value::Undefined
    };
    budget.check(host)?;
    batch.commit();
    Ok(CallStep::Forward {
        callee: constructor,
        receiver: Value::Undefined,
        new_target: Some(constructor),
        args: Source::Values(Arguments::Two([pattern, flags])),
        resume: After::Created(subject),
    })
}
