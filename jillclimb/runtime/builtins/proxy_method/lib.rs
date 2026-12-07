//! Proxy property access, prototype and extensibility internal methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::{Method, reflect};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const TRUE: CallStep<Resume> = Complete(Return(Value::Boolean(true)));
const FALSE: CallStep<Resume> = Complete(Return(Value::Boolean(false)));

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
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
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
                if !matches!(result, Value::Object(_) | Value::Null) {
                    return Ok(TYPE_ERROR);
                }
                return Extensible::Prototype {
                    expected: result,
                    set: false,
                }
                .read(heap, target);
            }
            Self::SetPrototypeOf(proto) => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                let expected = proto.map_or(Value::Null, Value::Object);
                return Extensible::Prototype {
                    expected,
                    set: true,
                }
                .read(heap, target);
            }
            Self::Has(key) => {
                if jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(TRUE);
                }
                (key, Own::Hidden(false))
            }
            Self::Delete(key) => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                (key, Own::Hidden(true))
            }
            Self::Get { key, .. } => (key, Own::Get(result)),
            Self::Set { key, value, .. } => {
                if !jillclimb_coerce::to_boolean(heap, result)? {
                    return Ok(FALSE);
                }
                (key, Own::Set(value))
            }
        };
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(target)?) {
            return reflect(
                heap,
                ReflectMethod::GetOwnPropertyDescriptor,
                Arguments::Two([Value::Object(target), key.value()]),
                Resume(Phase::Own(target, check)),
            );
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
    Prototype { expected: Value, set: bool },
}

#[derive(Clone, Copy, Debug)]
enum Own {
    Get(Value),
    Set(Value),
    Hidden(bool),
}

impl Own {
    fn finish<H>(
        self,
        heap: &Heap<H>,
        target: ObjectId,
        descriptor: Option<Descriptor>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(desc) = descriptor {
            if let Self::Hidden(result) = self {
                if !desc.configurable {
                    return Ok(TYPE_ERROR);
                }
                return Extensible::Open(result).read(heap, target);
            }
            if !desc.configurable {
                let valid = match (self, desc.kind) {
                    (
                        Self::Get(v) | Self::Set(v),
                        Kind::Data {
                            value,
                            writable: false,
                        },
                    ) => v.same_value(value),
                    (Self::Get(v), Kind::Accessor { get: None, .. }) => {
                        matches!(v, Value::Undefined)
                    }
                    (Self::Set(_), Kind::Accessor { set: None, .. }) => false,
                    _ => true,
                };
                if !valid {
                    return Ok(TYPE_ERROR);
                }
            }
        }
        Ok(match self {
            Self::Get(value) => Complete(Return(value)),
            Self::Set(_) => TRUE,
            Self::Hidden(success) => Complete(Return(Value::Boolean(success))),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Extensible {
    Same(bool),
    Closed,
    Open(bool),
    Prototype { expected: Value, set: bool },
}

impl Extensible {
    fn read<H>(self, heap: &Heap<H>, target: ObjectId) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
            return reflect(
                heap,
                ReflectMethod::IsExtensible,
                Arguments::One(Value::Object(target)),
                Resume(Phase::Extensible(target, self)),
            );
        }
        self.finish(heap, target, heap.extensible(target)?)
    }

    fn finish<H>(
        self,
        heap: &Heap<H>,
        target: ObjectId,
        extensible: bool,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let success = match self {
            Self::Same(expected) if extensible == expected => expected,
            Self::Closed if !extensible => true,
            Self::Open(result) if extensible => result,
            Self::Same(_) | Self::Closed | Self::Open(_) => return Ok(TYPE_ERROR),
            Self::Prototype { expected, set } => {
                if extensible {
                    return Ok(if set {
                        TRUE
                    } else {
                        Complete(Return(expected))
                    });
                }
                if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
                    return reflect(
                        heap,
                        ReflectMethod::GetPrototypeOf,
                        Arguments::One(Value::Object(target)),
                        Resume(Phase::Prototype { expected, set }),
                    );
                }
                let actual = heap.prototype(target)?.map_or(Value::Null, Value::Object);
                return Ok(prototype(expected, actual, set));
            }
        };
        Ok(Complete(Return(Value::Boolean(success))))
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
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(slots) = slots else {
        return Ok(TYPE_ERROR);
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

pub fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    let step = match next.0 {
        Phase::Lookup(slots, request) => request.invoke(heap, slots, value)?,
        Phase::Return => Complete(Return(value)),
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
        Phase::Prototype { expected, set } => prototype(expected, value, set),
    };
    budget.check(host)?;
    Ok(step)
}

fn prototype(expected: Value, actual: Value, set: bool) -> CallStep<Resume> {
    if !actual.same_value(expected) {
        TYPE_ERROR
    } else if set {
        TRUE
    } else {
        Complete(Return(expected))
    }
}
