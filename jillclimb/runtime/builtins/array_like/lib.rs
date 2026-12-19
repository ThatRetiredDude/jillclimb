//! Shared indexed access and construction of intrinsic arrays.

#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_coerce::to_number;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, index_units};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

pub use jillclimb_property::ArrayIndex;

/// A sole item fits in the continuation. Longer lists stay in the
/// VM's read-only frame. PREFIX counts the fixed arguments already saved
/// by the operation (the start and delete count for splice).
#[derive(Clone, Copy, Debug)]
pub struct Arguments<const PREFIX: usize = 0> {
    owner: PendingGetter<()>,
    items: Items,
}

impl<const PREFIX: usize> Arguments<PREFIX> {
    pub fn capture<H>(heap: &mut Heap<H>, args: &[Value]) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let items = match args.get(PREFIX..) {
            Some([value]) => Items::One(*value),
            _ => Items::Frame(args.len()),
        };
        Ok(Self {
            owner: heap.suspend_getter(())?,
            items,
        })
    }

    pub async fn reply<'a, H>(
        &'a self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        args: &'a [Value],
        result: Result<Value, Value>,
    ) -> Result<Result<(&'a [Value], Value), Value>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        let items = match &self.items {
            Items::One(value) if matches!(args.get(PREFIX..), Some([_])) => {
                core::slice::from_ref(value)
            }
            Items::Frame(count) if *count == args.len() => args.get(PREFIX..).unwrap_or_default(),
            Items::One(_) | Items::Frame(_) => return Err(Fault::InvalidState),
        };
        heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        Ok(result.map(|value| (items, value)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Items {
    One(Value),
    Frame(usize),
}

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

/// `LengthOfArrayLike` for data properties that need no guest calls.
/// Use the resumable array length operation for observable reads.
/// `None` denotes a guest `TypeError` during numeric conversion.
pub fn length_of<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<Option<Length>, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = b"length".map(u16::from);
    let Get::Value(value) = jillclimb_access::named(host, budget, heap, object, &name)? else {
        return Err(Fault::Unsupported);
    };
    Ok(to_number(host, budget, heap, value)?.map(Length::from_number))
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
    for (index, &value) in ArrayIndex::below(length).zip(items) {
        create_index(host, budget, heap, object, index, value)?;
    }
    Ok(object)
}

/// Install a data property on a fresh array inside a reserved batch.
pub fn create_index<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: ArrayIndex,
    value: Value,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::String(heap.intern_index(host, budget, index.get())?);
    if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
