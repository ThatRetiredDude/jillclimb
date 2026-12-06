//! Shared indexed access and construction of intrinsic arrays.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use coerce::to_number;
use heap::{Heap, HeapHost, ObjectKind, index_units};
use intrinsic::Intrinsic;
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, StringId, Value};

/// ECMA-262 `IsArray`. A revoked proxy requires a guest `TypeError`,
/// represented by `None`. This operation never consults a trap.
pub fn is_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<bool>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Value::Object(mut id) = value else {
        return Ok(Some(false));
    };
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let kind = heap.kind(id)?;
        let ObjectKind::Proxy { slots, .. } = kind else {
            return Ok(Some(matches!(kind, ObjectKind::Array { .. })));
        };
        let Some(slots) = slots else { return Ok(None) };
        // A proxy can refer only to a preexisting target. The decreasing
        // slot also bounds traversal when optional quotas are unlimited.
        if slots.target.index() >= id.index() {
            return Err(Fault::InvalidState);
        }
        id = slots.target;
    }
}

/// ECMA-262 `LengthOfArrayLike`. A length that cannot convert to Number
/// requires a guest `TypeError`, represented by `None`.
pub async fn length_of<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
) -> Result<Option<Length>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Get::Value(value) = pin!(length_get(host, budget, heap, object)).await? else {
        // TODO(anp) resume length conversion after running the getter.
        return Err(Fault::Unsupported);
    };
    Ok(to_number(host, budget, heap, value)?.map(Length::from_number))
}

/// None denotes a hole. A present property, including an inherited
/// property with the value undefined, yields Some.
pub async fn element<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
) -> Result<Option<Value>, Fault<H::Error>>
where
    H: HeapHost,
{
    match element_get(host, budget, heap, object, index).await? {
        None => Ok(None),
        Some(Get::Value(value)) => Ok(Some(value)),
        // TODO(anp) resume indexed reads after running the getter.
        Some(Get::Getter(_)) => Err(Fault::Unsupported),
    }
}

/// Read the length property, deferring any getter to the caller.
pub async fn length_get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
) -> Result<Get, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(pin!(lookup(
        host,
        budget,
        heap,
        object,
        &b"length".map(u16::from)
    ))
    .await?
    .unwrap_or(Get::Value(Value::Undefined)))
}

/// Read an index, distinguishing absence, a value and a getter.
pub async fn element_get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    pin!(lookup(host, budget, heap, object, units)).await
}

async fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(id) = heap.find(host, budget, units)? {
        return access::lookup(host, budget, heap, object, PropertyKey::String(id));
    }
    // A virtual length or string index can exist without an interned name.
    // Its value is a number or a canonical single-unit string. Neither can
    // refer to the temporary key. Roll that key back even on success.
    pin!(heap.reserve(host, budget, 1, units.len())).await?;
    let mut batch = heap.batch();
    let id = batch.intern(host, budget, units)?;
    access::lookup(host, budget, &batch, object, PropertyKey::String(id))
}

pub async fn length_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(key(host, budget, heap, &b"length".map(u16::from))).await
}

pub async fn index_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    index: usize,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    pin!(key(host, budget, heap, units)).await
}

async fn key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    units: &[u16],
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(id) = heap.find(host, budget, units)? {
        return Ok(id);
    }
    pin!(heap.reserve(host, budget, 1, units.len())).await?;
    heap.intern(host, budget, units)
}

/// Upper bound on the additional heap slots and UTF-16 units needed by
/// `array_from_list`. Each item needs a property and at most a ten-digit key.
pub fn list_capacity(items: usize) -> Option<(usize, usize)> {
    u32::try_from(items).ok()?;
    Some((
        items.checked_mul(2)?.checked_add(1)?,
        items.checked_mul(10)?,
    ))
}

/// ECMA-262 `CreateArrayFromList`. Reserve `list_capacity` and use a heap
/// batch so a fault cannot publish partially constructed properties.
pub fn array_from_list<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    items: &[Value],
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
    array_with_prototype(host, budget, heap, items, prototype)
}

/// Construct with an explicit prototype, under the same reservation and batch
/// requirements as `array_from_list`.
pub fn array_with_prototype<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    items: &[Value],
    prototype: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = u32::try_from(items.len()).map_err(|_| Fault::Overflow)?;
    let object = heap.create_object(
        host,
        budget,
        ObjectKind::Array {
            length,
            writable: true,
        },
        Some(prototype),
    )?;
    for (index, &value) in (0..length).zip(items) {
        create_index(host, budget, heap, object, index, value)?;
    }
    Ok(object)
}

/// Install a data property on a fresh array inside a reserved batch.
/// Reject 2^32 - 1, which would create a non-index property.
pub fn create_index<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: u32,
    value: Value,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    if index == u32::MAX {
        return Err(Fault::Overflow);
    }
    let key = PropertyKey::String(heap.intern_index(host, budget, index)?);
    if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
