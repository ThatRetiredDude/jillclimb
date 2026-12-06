//! Object literals, property references and assignment for the interpreter.

#![no_std]
#![forbid(unsafe_code)]

use access::{Get, Set};
use call::{BuiltinStep, ErrorKind};
use coerce::to_property_key;
use descriptor_value::normalize_length;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use property::Descriptor;
use to_object::to_object;
use value::{PropertyKey, Value};

/// Save the resolved key across a read-modify-write operation. Plain assignment
/// instead passes the original key to `set` after evaluating its right-hand side.
pub async fn resolve_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if matches!(receiver, Value::Null | Value::Undefined) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let key = to_property_key(host, budget, heap, key).await?;
    Ok(BuiltinStep::Return(match key {
        PropertyKey::String(id) => Value::String(id),
        PropertyKey::Symbol(id) => Value::Symbol(id),
    }))
}

pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(target) = to_object(host, budget, heap, receiver).await? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let key = to_property_key(host, budget, heap, key).await?;
    match access::get(host, budget, heap, target, key)? {
        Get::Value(value) => Ok(BuiltinStep::Return(value)),
        // TODO(anp) enter the getter in a guest frame with the original receiver.
        Get::Getter(_) => Err(Fault::Unsupported),
    }
}

pub async fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
    value: Value,
    strict: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(target) = to_object(host, budget, heap, receiver).await? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let key = to_property_key(host, budget, heap, key).await?;
    let written = match access::prepare_set(host, budget, heap, target, key, value, receiver)? {
        Set::Reject => false,
        Set::Define {
            object,
            mut descriptor,
            create,
        } => {
            if let Some(error) = normalize_length(host, budget, heap, object, key, &mut descriptor)?
            {
                return Ok(BuiltinStep::Error(error));
            }
            if create {
                heap.reserve(host, budget, 1, 0).await?;
            }
            heap.define(host, budget, object, key, descriptor)?
        }
        // TODO(anp) enter the setter in a guest frame and discard its return value.
        Set::Setter(_) => return Err(Fault::Unsupported),
    };
    if !written && strict {
        Ok(BuiltinStep::Error(ErrorKind::Type))
    } else {
        Ok(BuiltinStep::Return(value))
    }
}

/// Create an own data property. Unlike assignment this bypasses inherited setters.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
    value: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Value::Object(object) = receiver else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let key = to_property_key(host, budget, heap, key).await?;
    let mut descriptor = Descriptor::data(value).into();
    if let Some(error) = normalize_length(host, budget, heap, object, key, &mut descriptor)? {
        return Ok(BuiltinStep::Error(error));
    }
    if heap.own(host, budget, object, key)?.is_none() {
        heap.reserve(host, budget, 1, 0).await?;
    }
    if !heap.define(host, budget, object, key, descriptor)? {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    Ok(BuiltinStep::Return(value))
}

pub async fn new_object<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    create(
        host,
        budget,
        heap,
        ObjectKind::Ordinary,
        Intrinsic::ObjectPrototype,
    )
    .await
}

pub async fn new_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    create(
        host,
        budget,
        heap,
        ObjectKind::Array {
            length: 0,
            writable: true,
        },
        Intrinsic::ArrayPrototype,
    )
    .await
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: ObjectKind,
    prototype: Intrinsic,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(prototype)?;
    heap.reserve(host, budget, 1, 0).await?;
    let id = heap.create_object(host, budget, kind, Some(prototype))?;
    Ok(BuiltinStep::Return(Value::Object(id)))
}
