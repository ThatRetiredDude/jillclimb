//! Proxy property access, prototype and extensibility internal methods.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::{Method, reflect};
use jillclimb_value::{ObjectId, PropertyKey, Value};

use Decision::{Ready, Reject};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const TRUE: Decision = Ready(Complete(Return(Value::Boolean(true))));
const FALSE: Decision = Ready(Complete(Return(Value::Boolean(false))));

/// A property key has already been converted and a prototype validated.
/// An intercepted prototype-chain lookup preserves the original receiver.
#[derive(Clone, Copy, Debug)]
pub enum Request {
    GetPrototypeOf,
    SetPrototypeOf(Option<ObjectId>),
    IsExtensible,
    PreventExtensions,
    Has(PropertyKey),
    Get {
        key: PropertyKey,
        receiver: Value,
    },
    Set {
        key: PropertyKey,
        value: Value,
        receiver: Value,
    },
    Delete(PropertyKey),
}

impl Request {
    const fn method(self) -> ReflectMethod {
        match self {
            Self::GetPrototypeOf => ReflectMethod::GetPrototypeOf,
            Self::SetPrototypeOf(_) => ReflectMethod::SetPrototypeOf,
            Self::IsExtensible => ReflectMethod::IsExtensible,
            Self::PreventExtensions => ReflectMethod::PreventExtensions,
            Self::Has(_) => ReflectMethod::Has,
            Self::Get { .. } => ReflectMethod::Get,
            Self::Set { .. } => ReflectMethod::Set,
            Self::Delete(_) => ReflectMethod::DeleteProperty,
        }
    }

    fn args(self, target: ObjectId) -> Arguments {
        let target = Value::Object(target);
        match self {
            Self::GetPrototypeOf | Self::IsExtensible | Self::PreventExtensions => {
                Arguments::One(target)
            }
            Self::SetPrototypeOf(proto) => {
                Arguments::Two([target, proto.map_or(Value::Null, Value::Object)])
            }
            Self::Has(key) | Self::Delete(key) => Arguments::Two([target, key.value()]),
            Self::Get { key, receiver } => Arguments::Three([target, key.value(), receiver]),
            Self::Set {
                key,
                value,
                receiver,
            } => Arguments::Four([target, key.value(), value, receiver]),
        }
    }

    /// Resume lookup on an intercepted object with the original receiver.
    pub fn forward<H, R>(
        self,
        heap: &Heap<H>,
        target: ObjectId,
        next: R,
    ) -> Result<CallStep<R>, Fault<H::Error>>
    where
        H: HeapHost,
        R: Copy,
    {
        reflect(heap, self.method(), self.args(target), next)
    }

    fn invoke<H>(
        self,
        heap: &Heap<H>,
        slots: ProxySlots,
        trap: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match jillclimb_proxy_trap::method(heap, trap)? {
            Method::Invalid => Ok(TYPE_ERROR),
            Method::Absent => self.forward(heap, slots.target, Resume(Phase::Return)),
            Method::Trap(callee) => Ok(CallStep::Call {
                callee,
                receiver: Value::Object(slots.handler),
                args: self.args(slots.target),
                resume: Resume(Phase::Result(slots.target, self)),
            }),
        }
    }

    /// Invariants apply to the target's state *after* any trap effects.
    fn check<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        target: ObjectId,
        result: Value,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (key, check) = match self {
            Self::IsExtensible => {
                let expected = jillclimb_coerce::to_boolean(heap, result)?;
                return Extensible::Same(expected).read(heap, target);
            }
            Self::PreventExtensions => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                return Extensible::Closed.read(heap, target);
            }
            Self::GetPrototypeOf => {
                let expected = match result {
                    Value::Object(id) => Some(id),
                    Value::Null => None,
                    Value::Undefined
                    | Value::Boolean(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Symbol(_)
                    | Value::BigInt(_) => return Ok(Reject(Violation::InvalidPrototype)),
                };
                return Extensible::Prototype(Prototype {
                    expected,
                    access: Access::Get,
                })
                .read(heap, target);
            }
            Self::SetPrototypeOf(expected) => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                return Extensible::Prototype(Prototype {
                    expected,
                    access: Access::Set,
                })
                .read(heap, target);
            }
            Self::Has(key) => {
                if jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(TRUE);
                }
                (key, Own::Hidden(Omission::Has))
            }
            Self::Delete(key) => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                (key, Own::Hidden(Omission::Delete))
            }
            Self::Get { key, .. } => (key, Own::Access(Access::Get, result)),
            Self::Set { key, value, .. } => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                (key, Own::Access(Access::Set, value))
            }
        };
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(target)?) {
            return Ok(Ready(reflect(
                heap,
                ReflectMethod::GetOwnPropertyDescriptor,
                Arguments::Two([Value::Object(target), key.value()]),
                Resume(Phase::Own(target, check)),
            )?));
        }
        check.finish(heap, target, heap.own(host, budget, target, key)?)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup(ProxySlots, Request),
    Return,
    Result(ObjectId, Request),
    Own(ObjectId, Own),
    Extensible(ObjectId, Extensible),
    Prototype(Prototype),
}

#[derive(Clone, Copy, Debug)]
enum Own {
    Access(Access, Value),
    Hidden(Omission),
}

impl Own {
    fn finish<H>(
        self,
        heap: &Heap<H>,
        target: ObjectId,
        descriptor: Option<Descriptor>,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Hidden(op) => {
                let Some(desc) = descriptor else {
                    return Ok(op.accept());
                };
                if !desc.configurable {
                    return Ok(Reject(Violation::HiddenFixed(op)));
                }
                Extensible::Open(op).read(heap, target)
            }
            Self::Access(op, value) => {
                if let Some(desc) = descriptor
                    && !desc.configurable
                {
                    match desc.kind {
                        Kind::Data {
                            value: actual,
                            writable,
                        } => {
                            if !writable && !value.same_value(actual) {
                                return Ok(Reject(Violation::Frozen(op)));
                            }
                        }
                        Kind::Accessor { get, set } => {
                            let invalid = match op {
                                Access::Get => get.is_none() && !matches!(value, Value::Undefined),
                                Access::Set => set.is_none(),
                            };
                            if invalid {
                                return Ok(Reject(Violation::MissingAccessor(op)));
                            }
                        }
                    }
                }
                Ok(op.accept(value))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Extensible {
    Same(bool),
    Closed,
    Open(Omission),
    Prototype(Prototype),
}

impl Extensible {
    fn read<H>(self, heap: &Heap<H>, target: ObjectId) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
            return Ok(Ready(reflect(
                heap,
                ReflectMethod::IsExtensible,
                Arguments::One(Value::Object(target)),
                Resume(Phase::Extensible(target, self)),
            )?));
        }
        self.finish(heap, target, heap.extensible(target)?)
    }

    fn finish<H>(
        self,
        heap: &Heap<H>,
        target: ObjectId,
        extensible: bool,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self {
            Self::Same(expected) if extensible == expected => {
                Ready(Complete(Return(Value::Boolean(expected))))
            }
            Self::Same(_) => Reject(Violation::Extensibility),
            Self::Closed if !extensible => TRUE,
            Self::Closed => Reject(Violation::PreventExtensions),
            Self::Open(op) if extensible => op.accept(),
            Self::Open(op) => Reject(Violation::HiddenNonExtensible(op)),
            Self::Prototype(check) => {
                if extensible {
                    check
                        .access
                        .accept(check.expected.map_or(Value::Null, Value::Object))
                } else if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
                    Ready(reflect(
                        heap,
                        ReflectMethod::GetPrototypeOf,
                        Arguments::One(Value::Object(target)),
                        Resume(Phase::Prototype(check)),
                    )?)
                } else {
                    check.finish(heap.prototype(target)?.map_or(Value::Null, Value::Object))
                }
            }
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Prototype {
    expected: Option<ObjectId>,
    access: Access,
}

impl Prototype {
    fn finish(self, actual: Value) -> Decision {
        let expected = self.expected.map_or(Value::Null, Value::Object);
        if !actual.same_value(expected) {
            return Reject(Violation::PrototypeMismatch(self.access));
        }
        self.access.accept(expected)
    }
}

#[derive(Clone, Copy, Debug)]
enum Access {
    Get,
    Set,
}

impl Access {
    const fn accept(self, value: Value) -> Decision {
        match self {
            Self::Get => Ready(Complete(Return(value))),
            Self::Set => TRUE,
        }
    }
}

/// Both traps claim that a property is absent. Their success values differ.
#[derive(Clone, Copy, Debug)]
enum Omission {
    Has,
    Delete,
}

impl Omission {
    const fn accept(self) -> Decision {
        match self {
            Self::Has => FALSE,
            Self::Delete => TRUE,
        }
    }
}

enum Decision {
    Ready(CallStep<Resume>),
    Reject(Violation),
}

enum Violation {
    InvalidPrototype,
    PrototypeMismatch(Access),
    Extensibility,
    PreventExtensions,
    HiddenFixed(Omission),
    HiddenNonExtensible(Omission),
    Frozen(Access),
    MissingAccessor(Access),
}

impl Violation {
    /// Only the failed rule can leave the check. Diagnostic construction
    /// never coerces the key, the target or a rejected guest value.
    const fn diagnostic(self) -> Diagnostic<'static> {
        macro_rules! message {
            ($trap:ident, $reason:literal) => {
                concat!(
                    "Proxy handler's ",
                    stringify!($trap),
                    " trap violates invariant: ",
                    $reason
                )
            };
        }
        Diagnostic::Type(match self {
            Self::InvalidPrototype => message!(getPrototypeOf, "must return an object or null"),
            Self::PrototypeMismatch(Access::Get) => message!(
                getPrototypeOf,
                "cannot return a different prototype object for a non-extensible target"
            ),
            Self::PrototypeMismatch(Access::Set) => message!(
                setPrototypeOf,
                "the argument must match the prototype of the target if the target is non-extensible"
            ),
            Self::Extensibility => message!(
                isExtensible,
                "return value must match the target's extensibility"
            ),
            Self::PreventExtensions => message!(
                preventExtensions,
                "cannot return true if the target object is extensible"
            ),
            Self::HiddenFixed(Omission::Has) => message!(
                has,
                "a property cannot be reported as non-existent if it exists on the target \
                      as a non-configurable property"
            ),
            Self::HiddenFixed(Omission::Delete) => message!(
                deleteProperty,
                "cannot report a non-configurable own property of the target as deleted"
            ),
            Self::HiddenNonExtensible(Omission::Has) => message!(
                has,
                "a property cannot be reported as non-existent if it exists on the target \
                      and the target is non-extensible"
            ),
            Self::HiddenNonExtensible(Omission::Delete) => message!(
                deleteProperty,
                "cannot report an own property of a non-extensible target as deleted"
            ),
            Self::Frozen(Access::Get) => message!(
                get,
                "the returned value must match the value on the target if the property exists on \
                      the target as a non-writable, non-configurable own data property"
            ),
            Self::Frozen(Access::Set) => message!(
                set,
                "cannot return true for a property on the target which is a non-configurable, \
                      non-writable own data property unless the assigned value is the same"
            ),
            Self::MissingAccessor(Access::Get) => message!(
                get,
                "the returned value must be undefined if the property exists on the target as \
                      a non-configurable accessor property with an undefined get attribute"
            ),
            Self::MissingAccessor(Access::Set) => message!(
                set,
                "cannot return true for a property on the target which is a non-configurable \
                      own accessor property with an undefined set attribute"
            ),
        })
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: Option<ProxySlots>,
    request: Request,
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
        request.method()
    ))
    .await?;
    if let Complete(Return(value)) = step {
        request.invoke(heap, slots, value)
    } else {
        Ok(step.map_resume(|()| Resume(Phase::Lookup(slots, request))))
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
    let decision = match next.0 {
        Phase::Lookup(slots, request) => Ready(request.invoke(heap, slots, value)?),
        Phase::Return => Ready(Complete(Return(value))),
        Phase::Result(target, request) => request.check(host, budget, heap, target, value)?,
        Phase::Own(target, check) => check.finish(
            heap,
            target,
            jillclimb_proxy_trap::descriptor(host, budget, heap, value)?,
        )?,
        Phase::Extensible(target, check) => {
            let Value::Boolean(extensible) = value else {
                return Err(Fault::InvalidState);
            };
            check.finish(heap, target, extensible)?
        }
        Phase::Prototype(check) => check.finish(value),
    };
    budget.check(host)?;
    match decision {
        Ready(step) => Ok(step),
        Reject(reason) => {
            let object = pin!(reason.diagnostic().create(host, budget, heap)).await?;
            Ok(Complete(Throw(Value::Object(object))))
        }
    }
}
