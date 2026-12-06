//! ECMAScript iterator result construction.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, IteratorField};
use policy::{Budget, Fault};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

/// One ordinary object, two property names and two data properties.
pub const SLOTS: usize = 5;
/// UTF-16 units for "value" and "done".
pub const UNITS: usize = 9;

/// Create a standalone result when there is no outer batch.
pub async fn result<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    done: bool,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, SLOTS, UNITS)).await?;
    Ok(Value::Object(create(host, budget, heap, value, done)?))
}

/// `CreateIteratorResultObject`, with rollback on failure. A caller can
/// include both the result and its payload in an outer heap transaction.
pub fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    done: bool,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(value)?;
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let mut batch = heap.batch();
    let result = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (name, data) in [
        (IteratorField::Value, value),
        (IteratorField::Done, Value::Boolean(done)),
    ] {
        let key = PropertyKey::String(batch.intern(host, budget, name.units())?);
        if !batch.define(host, budget, result, key, Descriptor::data(data).into())? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(result)
}
