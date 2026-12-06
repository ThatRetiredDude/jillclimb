//! ECMAScript iterator result construction in pre-reserved heap storage.

#![forbid(unsafe_code)]
#![no_std]

use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

/// One ordinary object, two property names and two data properties.
pub const SLOTS: usize = 5;
/// UTF-16 units for "value" and "done".
pub const UNITS: usize = 9;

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
    for (name, data) in [("value", value), ("done", Value::Boolean(done))] {
        let key = PropertyKey::String(batch.intern_str(host, budget, name)?);
        if !batch.define(host, budget, result, key, Descriptor::data(data).into())? {
            return Err(Fault::InvalidState);
        }
    }
    batch.commit();
    Ok(result)
}
