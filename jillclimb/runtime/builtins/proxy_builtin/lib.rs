//! The Proxy constructor and `Proxy.revocable`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_error_object::{Diagnostic, TypeMessage};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_intrinsic::{Intrinsic, ProxyMethod};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// The VM establishes constructability of the new target. Proxy creation
/// never reads its prototype or invokes any target or handler trap.
pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &Programs<H>,
    method: ProxyMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_none() && method == ProxyMethod::Constructor {
        let message = Diagnostic::Type("Proxy constructor must be called with 'new'");
        let id = pin!(message.create(host, budget, heap)).await?;
        return Ok(BuiltinStep::Throw(Value::Object(id)));
    }
    if call.new_target.is_some() && method == ProxyMethod::Revocable {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let (Value::Object(target), Value::Object(handler)) = (call.arg(0), call.arg(1)) else {
        let (before, value) = if matches!(call.arg(0), Value::Object(_)) {
            (
                "Expected handler argument of Proxy constructor to be object, got ",
                call.arg(1),
            )
        } else {
            (
                "Expected target argument of Proxy constructor to be object, got ",
                call.arg(0),
            )
        };
        let message = TypeMessage {
            before,
            value,
            after: "",
        };
        let id = pin!(message.create(host, budget, heap)).await?;
        return Ok(BuiltinStep::Throw(Value::Object(id)));
    };
    heap.kind(handler)?;
    let kind = if !heap.kind(target)?.is_callable() {
        ProxyKind::Object
    } else if jillclimb_constructors::is_constructor(host, budget, heap, programs, target)? {
        ProxyKind::Constructor
    } else {
        ProxyKind::Function
    };
    let kind = ObjectKind::Proxy {
        kind,
        slots: Some(ProxySlots { target, handler }),
    };
    let object = match method {
        ProxyMethod::Constructor => {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            heap.create_object(host, budget, kind, None)?
        }
        ProxyMethod::Revocable => {
            // Three objects, four properties and up to five strings.
            pin!(heap.reserve(host, budget, 12, "lengthnameproxyrevoke".len())).await?;
            let mut batch = heap.batch();
            let object = revocable(host, budget, &mut batch, kind)?;
            budget.check(host)?;
            batch.commit();
            object
        }
    };
    Ok(BuiltinStep::Return(Value::Object(object)))
}

fn revocable<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: ObjectKind,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let function = heap.intrinsic(Intrinsic::FunctionPrototype)?;
    let object = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let proxy = heap.create_object(host, budget, kind, None)?;
    let revoke = heap.create_object(
        host,
        budget,
        ObjectKind::ProxyRevoker(Some(proxy)),
        Some(function),
    )?;
    let result = heap.create_object(host, budget, ObjectKind::Ordinary, Some(object))?;
    let empty = heap.intern_str(host, budget, "")?;
    for (id, name, value) in [
        (revoke, "length", Value::Number(0.0)),
        (revoke, "name", Value::String(empty)),
        (result, "proxy", Value::Object(proxy)),
        (result, "revoke", Value::Object(revoke)),
    ] {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        let descriptor = if id == result {
            Descriptor::data(value)
        } else {
            Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Data {
                    value,
                    writable: false,
                },
            }
        };
        if !heap.define(host, budget, id, key, descriptor.into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(result)
}
