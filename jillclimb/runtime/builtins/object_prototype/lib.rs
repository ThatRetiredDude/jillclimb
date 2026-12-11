//! Object construction and the prototype methods, including legacy accessors.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, ObjectMethod, ReflectMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_proxy_trap::reflect;
use jillclimb_to_object::{to_object, wrapper_prototype};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const TRUE: CallStep<Resume> = Complete(Return(Value::Boolean(true)));
const FALSE: CallStep<Resume> = Complete(Return(Value::Boolean(false)));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Construct(ObjectId),
    Get,
    Set(Value),
    Test(Option<ObjectId>),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if method == ObjectMethod::Constructor {
        return pin!(construct(host, budget, heap, call)).await;
    }
    if matches!(
        method,
        ObjectMethod::SetPrototypeOf | ObjectMethod::ProtoSet
    ) {
        return set(host, budget, heap, method, call);
    }
    if method == ObjectMethod::IsPrototypeOf {
        let Value::Object(current) = call.arg(0) else {
            return Ok(FALSE);
        };
        heap.check_value(call.receiver)?;
        let prototype = if let Value::Object(id) = call.receiver {
            Some(id)
        } else if matches!(call.receiver, Value::Undefined | Value::Null) {
            return Ok(TYPE_ERROR);
        } else {
            // No parent can be identical to a fresh, unexposed wrapper.
            // The chain traversal itself may still invoke proxy traps.
            None
        };
        return test(host, budget, heap, current, prototype);
    }
    let target = if method == ObjectMethod::GetPrototypeOf {
        call.arg(0)
    } else if matches!(method, ObjectMethod::ProtoGet | ObjectMethod::ValueOf) {
        call.receiver
    } else {
        return Err(Fault::InvalidState);
    };
    if method == ObjectMethod::ValueOf {
        let Some(id) = pin!(to_object(host, budget, heap, target)).await? else {
            return Ok(TYPE_ERROR);
        };
        return Ok(Complete(Return(Value::Object(id))));
    }
    let Value::Object(id) = target else {
        let Some(prototype) = wrapper_prototype(host, budget, heap, target)? else {
            return Ok(TYPE_ERROR);
        };
        return Ok(Complete(Return(Value::Object(prototype))));
    };
    if matches!(heap.kind(id)?, ObjectKind::Proxy { .. }) {
        return reflect(
            heap,
            ReflectMethod::GetPrototypeOf,
            Arguments::One(target),
            Resume(Phase::Get),
        );
    }
    let proto = heap.prototype(id)?.map_or(Value::Null, Value::Object);
    Ok(Complete(Return(proto)))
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
        Phase::Construct(target) => {
            let Some(proto) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                Intrinsic::ObjectPrototype,
            )?
            else {
                return Ok(TYPE_ERROR);
            };
            pin!(instance(host, budget, heap, proto)).await
        }
        Phase::Get => {
            if !matches!(value, Value::Object(_) | Value::Null) {
                return Err(Fault::InvalidState);
            }
            Ok(Complete(Return(value)))
        }
        Phase::Set(returned) => {
            let Value::Boolean(success) = value else {
                return Err(Fault::InvalidState);
            };
            Ok(if success {
                Complete(Return(returned))
            } else {
                let message = jillclimb_error_object::Diagnostic::Type(
                    "Object's [[SetPrototypeOf]] method returned false",
                );
                let error = pin!(message.create(host, budget, heap)).await?;
                Complete(Throw(Value::Object(error)))
            })
        }
        Phase::Test(prototype) => {
            if let Value::Object(parent) = value {
                if Some(parent) == prototype {
                    return Ok(TRUE);
                }
                test(host, budget, heap, parent, prototype)
            } else if matches!(value, Value::Null) {
                Ok(FALSE)
            } else {
                Err(Fault::InvalidState)
            }
        }
    }
}

/// Each proxy can report a different parent on every visit. A repeated
/// object is observable, and each traversal still consumes fuel.
fn test<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    mut current: ObjectId,
    prototype: Option<ObjectId>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    // An uninterrupted chain of ordinary parents is acyclic. Reset
    // this structural bound after every guest effect.
    let mut remaining = heap.slot_count()?;
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
        if matches!(heap.kind(current)?, ObjectKind::Proxy { .. }) {
            return reflect(
                heap,
                ReflectMethod::GetPrototypeOf,
                Arguments::One(Value::Object(current)),
                Resume(Phase::Test(prototype)),
            );
        }
        let Some(parent) = heap.prototype(current)? else {
            return Ok(FALSE);
        };
        if Some(parent) == prototype {
            return Ok(TRUE);
        }
        current = parent;
    }
}

fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let legacy = method == ObjectMethod::ProtoSet;
    let (target, proto, result) = if legacy {
        (call.receiver, call.arg(0), Value::Undefined)
    } else {
        (call.arg(0), call.arg(1), call.arg(0))
    };
    if matches!(target, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    let prototype = if let Value::Object(id) = proto {
        Some(id)
    } else if matches!(proto, Value::Null) {
        None
    } else {
        return Ok(if legacy {
            Complete(Return(result))
        } else {
            TYPE_ERROR
        });
    };
    if let Value::Object(id) = target {
        if matches!(heap.kind(id)?, ObjectKind::Proxy { .. }) {
            return reflect(
                heap,
                ReflectMethod::SetPrototypeOf,
                Arguments::Two([target, proto]),
                Resume(Phase::Set(result)),
            );
        }
        if !heap.set_prototype(host, budget, id, prototype)? {
            return Ok(TYPE_ERROR);
        }
    }
    Ok(Complete(Return(result)))
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let default = Intrinsic::ObjectPrototype;
    let prototype = if let Some(target) = call.new_target
        && target != heap.intrinsic(Intrinsic::Object)?
    {
        match pin!(jillclimb_constructor_prototype::begin(
            host, budget, heap, target, default
        ))
        .await?
        {
            Step::Ready(id) => id,
            Step::Invoke(step) => return Ok(step.map_resume(|()| Resume(Phase::Construct(target)))),
        }
    } else if let Some(object) = pin!(to_object(host, budget, heap, call.arg(0))).await? {
        return Ok(Complete(Return(Value::Object(object))));
    } else {
        heap.intrinsic(default)?
    };
    pin!(instance(host, budget, heap, prototype)).await
}

async fn instance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    Ok(Complete(Return(Value::Object(id))))
}
