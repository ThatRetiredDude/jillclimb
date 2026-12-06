//! String pattern methods. Preserve the receiver until symbol dispatch
//! finishes and suspend at every guest getter, conversion and invocation.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, StringMethod, WellKnownSymbol};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use regexp_index::Modes;
use value::{ObjectId, PropertyKey, StringId, Value};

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
    after: After,
}

impl Resume {
    pub const fn method(self) -> StringMethod {
        self.method
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get(ObjectId, Property),
    Convert(Input, primitive::Resume),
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
    fn get<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        method: StringMethod,
        object: ObjectId,
    ) -> Result<access::Get, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let key = match self {
            Self::IsRegExp => PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?),
            Self::Flags => {
                let Some(key) = heap.find(host, budget, &b"flags".map(u16::from))? else {
                    return Ok(access::Get::Value(Value::Undefined));
                };
                PropertyKey::String(key)
            }
            Self::Hook(_) => {
                let (_, symbol) = HOOKS
                    .into_iter()
                    .find(|&(candidate, _)| method == candidate)
                    .ok_or(Fault::InvalidState)?;
                PropertyKey::Symbol(heap.well_known(symbol)?)
            }
        };
        access::get(host, budget, heap, object, key)
    }

    fn received<H>(
        self,
        heap: &Heap<H>,
        method: StringMethod,
        call: Call<'_>,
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
                    coerce::to_boolean(heap, value)?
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
                    Arguments::Two([subject, call.arg(1)])
                } else {
                    Arguments::One(subject)
                };
                Ok(Action::Done(CallStep::Call {
                    callee,
                    receiver: Value::Object(object),
                    args,
                    resume: Resume {
                        method,
                        after: After::Called,
                    },
                }))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Flags(ObjectId),
    Subject,
    Pattern(StringId),
}

impl Input {
    fn converted(self, method: StringMethod, step: CallStep<primitive::Resume>) -> Action {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Action::Text(self, value)
        } else {
            Action::Done(step.map_resume(|resume| Resume {
                method,
                after: After::Convert(self, resume),
            }))
        }
    }
}

enum Action {
    Get(ObjectId, Property),
    Convert(Input, Value),
    Text(Input, Value),
    Create(StringId, Value),
    Done(CallStep<Resume>),
    Fallback,
}

impl Action {
    const fn without_hook(method: StringMethod, call: Call<'_>) -> Self {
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
    budget.charge(host, Resource::Fuel, 1)?;
    let reject = rejects_regexp(method);
    if !reject && !HOOKS.iter().any(|&(candidate, _)| candidate == method) {
        return Err(Fault::InvalidState);
    }
    let action =
        if call.new_target.is_some() || matches!(call.receiver, Value::Null | Value::Undefined) {
            TYPE_ERROR
        } else if let Value::Object(object) = call.arg(0) {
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
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(Some(CallStep::Complete(BuiltinStep::Throw(error)))),
    };
    let method = resume.method;
    let action = match resume.after {
        After::Get(object, property) => property.received(heap, method, call, object, value)?,
        After::Convert(input, pending) => {
            let step = pin!(primitive::resume(host, budget, heap, pending, Ok(value))).await?;
            input.converted(method, step)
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
    call: Call<'_>,
    mut action: Action,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        action = match action {
            Action::Get(object, property) => {
                match property.get(host, budget, heap, method, object)? {
                    access::Get::Value(value) => {
                        property.received(heap, method, call, object, value)?
                    }
                    access::Get::Getter(callee) => Action::Done(CallStep::Call {
                        callee,
                        receiver: Value::Object(object),
                        args: Arguments::None,
                        resume: Resume {
                            method,
                            after: After::Get(object, property),
                        },
                    }),
                }
            }
            Action::Convert(input, value) => {
                let step = pin!(primitive::begin(host, budget, heap, value, Hint::String)).await?;
                input.converted(method, step)
            }
            Action::Text(Input::Flags(object), value) => {
                let Some(flags) = coerce::Text::new(value)? else {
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
            Action::Text(input, value) => {
                if let Some(text) = pin!(coerce::to_string(host, budget, heap, value)).await? {
                    if let Input::Pattern(subject) = input {
                        Action::Create(subject, Value::String(text))
                    } else if matches!(call.arg(0), Value::Undefined) {
                        Action::Create(text, Value::Undefined)
                    } else {
                        Action::Convert(Input::Pattern(text), call.arg(0))
                    }
                } else {
                    TYPE_ERROR
                }
            }
            Action::Create(subject, pattern) => {
                // Only undefined or a converted String reaches the intrinsic
                // constructor. It cannot reuse an incoming RegExp instance.
                let flags = if method == StringMethod::MatchAll {
                    Value::String(heap.intern(host, budget, &[u16::from(b'g')])?)
                } else {
                    Value::Undefined
                };
                let constructor = heap.intrinsic(Intrinsic::RegExp)?;
                Action::Done(CallStep::Forward {
                    callee: constructor,
                    receiver: Value::Undefined,
                    new_target: Some(constructor),
                    args: Source::Values(Arguments::Two([pattern, flags])),
                    resume: Resume {
                        method,
                        after: After::Created(subject),
                    },
                })
            }
            Action::Done(step) => return Ok(Some(step)),
            Action::Fallback => return Ok(None),
        };
    }
}
