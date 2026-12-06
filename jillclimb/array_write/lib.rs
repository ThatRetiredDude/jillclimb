//! Indexed writes by Array methods. New keys and properties are published
//! together. A setter request leaves invocation to the calling native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind, index_units};
use length::Length;
use policy::{Budget, Fault, Resource};
use property::{Descriptor, Kind, array_index};
use value::{ObjectId, PropertyKey, StringId, Value};

/// Strict Set. Invoke a requested setter on the original receiver with
/// the assigned value as its only argument. Ignore its normal return.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Set {
    Written,
    Error(ErrorKind),
    Setter(ObjectId),
}

impl Set {
    /// Resume after a setter's normal return. A rejection is always
    /// an abrupt completion, even for callers in non-strict code.
    pub const fn step<R>(self, receiver: ObjectId, value: Value, resume: R) -> Option<CallStep<R>>
    where
        R: Copy,
    {
        match self {
            Self::Written => None,
            Self::Error(kind) => Some(CallStep::Complete(BuiltinStep::Error(kind))),
            Self::Setter(callee) => Some(CallStep::Call {
                callee,
                receiver: Value::Object(receiver),
                args: Arguments::One(value),
                resume,
            }),
        }
    }

    const fn written(ok: bool) -> Self {
        if ok {
            Self::Written
        } else {
            Self::Error(ErrorKind::Type)
        }
    }
}

/// `CreateDataProperty` ignores inherited descriptors and replaces
/// configurable own properties with ordinary mutable data.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    value: Value,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    let name = heap.find(host, budget, units)?;
    if let Some(id) = name {
        let key = PropertyKey::String(id);
        if heap.own(host, budget, object, key)?.is_some() {
            return heap.define(host, budget, object, key, Descriptor::data(value).into());
        }
    } else if heap.own_units(host, budget, object, units)?.is_some() {
        // An uninterned own index can only be a virtual, immutable name.
        return Ok(false);
    }
    pin!(create(host, budget, heap, object, units, name, value)).await
}

pub async fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    value: Value,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    pin!(assign(host, budget, heap, object, units, value)).await
}

/// Set a length already derived by the caller. Real Arrays have a
/// 32-bit virtual length. Other receivers retain the full safe integer.
pub async fn set_length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    length: Length,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if let ObjectKind::Array { writable, .. } = heap.kind(object)? {
        // OrdinarySet checks writability before ArraySetLength.
        if !writable {
            return Ok(Set::Error(ErrorKind::Type));
        }
        let Ok(length) = u32::try_from(length.get()) else {
            return Ok(Set::Error(ErrorKind::Range));
        };
        return Ok(Set::written(
            heap.set_array_length(host, budget, object, length)?,
        ));
    }
    let units = b"length".map(u16::from);
    pin!(assign(
        host,
        budget,
        heap,
        object,
        &units,
        Value::Number(length.number())
    ))
    .await
}

/// Only an own property can prevent deletion. An absent key is never interned.
pub fn delete<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    if let Some(name) = heap.find(host, budget, units)? {
        return heap.delete(host, budget, object, PropertyKey::String(name));
    }
    Ok(heap.own_units(host, budget, object, units)?.is_none())
}

async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    value: Value,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let name = heap.find(host, budget, units)?;
    if let Some(id) = name {
        let key = PropertyKey::String(id);
        match access::prepare_set(
            host,
            budget,
            heap,
            object,
            key,
            value,
            Value::Object(object),
        )? {
            access::Set::Reject => return Ok(Set::Error(ErrorKind::Type)),
            access::Set::Setter(id) => return Ok(Set::Setter(id)),
            access::Set::Define {
                descriptor,
                create: false,
                ..
            } => {
                return Ok(Set::written(
                    heap.define(host, budget, object, key, descriptor)?,
                ));
            }
            access::Set::Define { create: true, .. } => {}
        }
    } else if let Some(desc) = heap.lookup_units(host, budget, object, units)?
        && !matches!(desc.kind, Kind::Data { writable: true, .. })
    {
        // Virtual string indices and lengths can also be inherited.
        return Ok(Set::Error(ErrorKind::Type));
    }
    Ok(Set::written(
        pin!(create(host, budget, heap, object, units, name, value)).await?,
    ))
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    name: Option<StringId>,
    value: Value,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if !heap.extensible(object)? {
        return Ok(false);
    }
    if let ObjectKind::Array {
        length,
        writable: false,
    } = heap.kind(object)?
        && array_index(units).is_some_and(|index| index >= length)
    {
        return Ok(false);
    }
    let desc = Descriptor::data(value).into();
    if let Some(key) = name {
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        return heap.define(host, budget, object, PropertyKey::String(key), desc);
    }
    pin!(heap.reserve(host, budget, 2, units.len())).await?;
    let mut batch = heap.batch();
    let key = batch.intern(host, budget, units)?;
    batch.commit_define(host, budget, object, PropertyKey::String(key), desc)
}
