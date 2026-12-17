//! Proxy `[[GetOwnProperty]]` and `[[DefineOwnProperty]]`.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind, OwnQuery};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::Exposure;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Change, Element, Kind, Partial};
use jillclimb_proxy_trap::{Current, Method, reflect};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const ABSENT: CallStep<Resume> = Complete(Return(Value::Undefined));

/// The caller converts the key and any descriptor before checking revocation.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Get(Option<OwnQuery>),
    Define(Partial),
}

impl Action {
    const fn method(self) -> ReflectMethod {
        match self {
            Self::Get(_) => ReflectMethod::GetOwnPropertyDescriptor,
            Self::Define(_) => ReflectMethod::DefineProperty,
        }
    }

    async fn invoke<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        slots: ProxySlots,
        key: PropertyKey,
        trap: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(slots.target);
        let callee = match jillclimb_proxy_trap::method(heap, trap)? {
            Method::Invalid => return Ok(TYPE_ERROR),
            Method::Absent => {
                let next = Resume(Phase::Forward);
                if let Self::Get(Some(query)) = self {
                    return jillclimb_proxy_trap::query(heap, query, slots.target, key, next);
                }
                return if let Self::Define(update) = self {
                    pin!(jillclimb_descriptor_value::request(
                        host,
                        budget,
                        heap,
                        slots.target,
                        key,
                        update,
                        next
                    ))
                    .await
                } else {
                    reflect(
                        heap,
                        self.method(),
                        Arguments::Two([target, key.value()]),
                        next,
                    )
                };
            }
            Method::Trap(callee) => callee,
        };
        let args = if let Self::Define(update) = self {
            let object = pin!(jillclimb_descriptor_value::publish(
                host,
                budget,
                heap,
                update,
                Exposure::Guest
            ))
            .await?;
            Arguments::Three([target, key.value(), Value::Object(object)])
        } else {
            Arguments::Two([target, key.value()])
        };
        Ok(CallStep::Call {
            callee,
            receiver: Value::Object(slots.handler),
            args,
            // Mutating the guest descriptor cannot change the original request.
            resume: Resume(Phase::Result(slots.target, key, self)),
        })
    }

    async fn result<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        target: ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let answer = match self {
            Self::Get(_) => match value {
                Value::Undefined => Answer::Absent,
                Value::Object(id) => Answer::Reported(id),
                Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => {
                    return pin!(Violation::InvalidResult.reject(host, budget, heap)).await;
                }
            },
            Self::Define(update) => {
                if !jillclimb_coerce::to_boolean(heap, value)? {
                    return Ok(Complete(Return(Value::Boolean(false))));
                }
                Answer::Defined(update)
            }
        };
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(target)?) {
            let query = match answer {
                Answer::Reported(_)
                | Answer::Defined(Partial {
                    change: Change::Data { value: Some(_), .. },
                    ..
                }) => OwnQuery::FixedValue,
                Answer::Absent | Answer::Defined(_) => OwnQuery::Attributes,
            };
            return jillclimb_proxy_trap::query(
                heap,
                query,
                target,
                key,
                Resume(Phase::Own(target, answer)),
            );
        }
        let current = heap
            .own(host, budget, target, key)?
            .map(Current::Descriptor);
        pin!(answer.inspect(host, budget, heap, target, current)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup(ProxySlots, PropertyKey, Action),
    Forward,
    Result(ObjectId, PropertyKey, Action),
    Own(ObjectId, Answer),
    Extensible(Option<Current>, Answer),
    Attributes(Check, jillclimb_descriptor_read::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    Absent,
    Reported(ObjectId),
    Defined(Partial),
}

impl Answer {
    async fn inspect<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        target: ObjectId,
        current: Option<Current>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(self, Self::Absent) {
            let Some(descriptor) = current else {
                return Ok(ABSENT);
            };
            if !descriptor.attributes().configurable {
                return pin!(Violation::HiddenFixed.reject(host, budget, heap)).await;
            }
        }
        if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
            return reflect(
                heap,
                ReflectMethod::IsExtensible,
                Arguments::One(Value::Object(target)),
                Resume(Phase::Extensible(current, self)),
            );
        }
        let check = Check {
            current,
            extensible: heap.extensible(target)?,
        };
        pin!(self.finish(host, budget, heap, check)).await
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        check: Check,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Absent if check.extensible => Ok(ABSENT),
            Self::Absent => pin!(Violation::HiddenOnNonExtensible.reject(host, budget, heap)).await,
            Self::Defined(update) => match check.conflict(update) {
                None => Ok(Complete(Return(Value::Boolean(true)))),
                Some(reason) => pin!(Violation::Define(reason).reject(host, budget, heap)).await,
            },
            Self::Reported(id) => {
                let read = jillclimb_descriptor_read::read(host, budget, heap, id)?;
                pin!(check.attributes(host, budget, heap, read)).await
            }
        }
    }
}

/// Both facts are captured after the trap, before any effects while
/// converting the reported object with `ToPropertyDescriptor`.
#[derive(Clone, Copy, Debug)]
struct Check {
    current: Option<Current>,
    extensible: bool,
}

impl Check {
    /// Apply the shared compatibility rule first. A Proxy cannot report a
    /// stronger restriction until the trap has actually imposed it.
    fn conflict(self, update: Partial) -> Option<Conflict> {
        let current = match self.current {
            Some(Current::Element(Element::Mutable)) => {
                return (update.configurable == Some(false)).then_some(Conflict::Configurable);
            }
            Some(Current::Element(Element::Immutable)) => {
                // No value was proposed. A frozen indexed property may
                // only reaffirm its existing data attributes.
                let compatible = update.configurable != Some(true)
                    && update.enumerable != Some(false)
                    && matches!(
                        update.change,
                        Change::Generic
                            | Change::Accessor {
                                get: None,
                                set: None
                            }
                            | Change::Data {
                                value: None,
                                writable: None | Some(false),
                            }
                    );
                return (!compatible).then_some(Conflict::Incompatible);
            }
            Some(Current::Descriptor(desc)) => Some(desc),
            None => None,
        };
        let Ok(applied) =
            update.apply::<Infallible>(current, self.extensible, |a, b| Ok(a.same_value(b)));
        if applied.is_none() {
            return Some(if self.current.is_none() {
                Conflict::NonExtensible
            } else {
                Conflict::Incompatible
            });
        }
        let Some(current) = current else {
            return (update.configurable == Some(false)).then_some(Conflict::Missing);
        };
        if current.configurable {
            return (update.configurable == Some(false)).then_some(Conflict::Configurable);
        }
        matches!(
            (current.kind, update.change),
            (
                Kind::Data { writable: true, .. },
                Change::Data {
                    writable: Some(false),
                    ..
                }
            )
        )
        .then_some(Conflict::Writable)
    }

    async fn attributes<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        read: Read,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match read {
            Read::Invalid => Ok(TYPE_ERROR),
            Read::Intercept(next) => {
                let step = pin!(next.intercept(host, budget, heap)).await?;
                Ok(step.map_resume(|next| Resume(Phase::Attributes(self, next))))
            }
            Read::Getter {
                callee,
                receiver,
                resume,
            } => Ok(CallStep::Call {
                callee,
                receiver: Value::Object(receiver),
                args: Arguments::None,
                resume: Resume(Phase::Attributes(self, resume)),
            }),
            Read::Complete(update) => {
                let full = update.complete().into();
                if let Some(reason) = self.conflict(full) {
                    return pin!(Violation::Report(reason).reject(host, budget, heap)).await;
                }
                let id = pin!(jillclimb_descriptor_value::publish(
                    host,
                    budget,
                    heap,
                    full,
                    Exposure::Guest
                ))
                .await?;
                Ok(Complete(Return(Value::Object(id))))
            }
        }
    }
}

enum Conflict {
    NonExtensible,
    Incompatible,
    Missing,
    Configurable,
    Writable,
}

enum Violation {
    InvalidResult,
    HiddenFixed,
    HiddenOnNonExtensible,
    Report(Conflict),
    Define(Conflict),
}

impl Violation {
    /// Diagnostics describe the rule without reading the property key, the
    /// rejected value, or any guest Error constructor.
    async fn reject<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        macro_rules! message {
            (get, $reason:literal) => {
                concat!("Proxy getOwnPropertyDescriptor: ", $reason)
            };
            (define, $reason:literal) => {
                concat!("Proxy defineProperty: ", $reason)
            };
        }
        let message = match self {
            Self::InvalidResult => message!(get, "expected an object or undefined"),
            Self::HiddenFixed => message!(get, "cannot hide a non-configurable property"),
            Self::HiddenOnNonExtensible => {
                message!(get, "cannot hide a property on a non-extensible target")
            }
            Self::Report(Conflict::NonExtensible) => {
                message!(get, "cannot add a property to a non-extensible target")
            }
            Self::Report(Conflict::Incompatible) => {
                message!(get, "descriptor conflicts with the target property")
            }
            Self::Report(Conflict::Missing | Conflict::Configurable) => message!(
                get,
                "reported a missing or configurable property as non-configurable"
            ),
            Self::Report(Conflict::Writable) => {
                message!(get, "non-configurable property is still writable")
            }
            Self::Define(Conflict::NonExtensible) => {
                message!(define, "cannot add a property to a non-extensible target")
            }
            Self::Define(Conflict::Incompatible) => {
                message!(define, "descriptor conflicts with the target property")
            }
            Self::Define(Conflict::Missing) => {
                message!(define, "non-configurable property was not created")
            }
            Self::Define(Conflict::Configurable) => {
                message!(define, "property is still configurable")
            }
            Self::Define(Conflict::Writable) => {
                message!(define, "non-configurable property is still writable")
            }
        };
        let object = pin!(Diagnostic::Type(message).create(host, budget, heap)).await?;
        Ok(Complete(Throw(Value::Object(object))))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: Option<ProxySlots>,
    key: PropertyKey,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Some(slots) = slots else {
        return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
    };
    let step = pin!(jillclimb_proxy_trap::lookup(
        host,
        budget,
        heap,
        slots,
        action.method()
    ))
    .await?;
    if let Complete(Return(value)) = step {
        pin!(action.invoke(host, budget, heap, slots, key, value)).await
    } else {
        Ok(step.map_resume(|()| Resume(Phase::Lookup(slots, key, action))))
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    match next.0 {
        Phase::Lookup(slots, key, action) => {
            pin!(action.invoke(host, budget, heap, slots, key, value)).await
        }
        Phase::Forward => Ok(Complete(Return(value))),
        Phase::Result(target, key, action) => {
            pin!(action.result(host, budget, heap, target, key, value)).await
        }
        Phase::Own(target, answer) => {
            let current = jillclimb_proxy_trap::current(host, budget, heap, value)?;
            pin!(answer.inspect(host, budget, heap, target, current)).await
        }
        Phase::Extensible(current, answer) => {
            let Value::Boolean(extensible) = value else {
                return Err(Fault::InvalidState);
            };
            pin!(answer.finish(
                host,
                budget,
                heap,
                Check {
                    current,
                    extensible
                }
            ))
            .await
        }
        Phase::Attributes(check, next) => {
            let read = next.read(host, budget, heap, value)?;
            pin!(check.attributes(host, budget, heap, read)).await
        }
    }
}
