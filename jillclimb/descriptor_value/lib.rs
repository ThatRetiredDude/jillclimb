//! Conversion between ECMAScript property descriptors and guest objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::ErrorKind;
use coerce::to_number;
use descriptor_read::Read;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use length::array_length;
use policy::{Budget, Fault};
use property::{Change, Descriptor, Kind, Partial};
use value::{ObjectId, PropertyKey, Value};

/// One object, up to four property names and four properties.
pub const SLOTS: usize = 9;
/// The two accessor names are shorter than the two data names.
pub const UNITS: usize = "valuewritableenumerableconfigurable".len();

/// Reflect returns false for a rejected definition. Object throws instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Definition {
    Applied,
    Rejected,
    Error(ErrorKind),
}

/// Resolve an own descriptor into a fresh ordinary object or undefined.
/// No fields are published if storage or cancellation checks fail.
pub async fn get_own<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(descriptor) = heap.own(host, budget, object, key)? else {
        return Ok(Value::Undefined);
    };
    pin!(heap.reserve(host, budget, SLOTS, UNITS)).await?;
    let mut batch = heap.batch();
    let result = from_descriptor(host, budget, &mut batch, descriptor)?;
    budget.check(host)?;
    batch.commit();
    Ok(Value::Object(result))
}

/// Shared by `Object.defineProperty` and `Reflect.defineProperty` after
/// validating the target and converting the key.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    attributes: Value,
) -> Result<Definition, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(attributes) = attributes else {
        return Ok(Definition::Error(ErrorKind::Type));
    };
    let Some(update) = to_descriptor(host, budget, heap, attributes)? else {
        return Ok(Definition::Error(ErrorKind::Type));
    };
    pin!(apply(host, budget, heap, object, key, update)).await
}

/// Define an already converted descriptor. Callers that allow guest calls
/// must resolve object-valued array lengths before reaching this operation.
pub async fn apply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    mut update: Partial,
) -> Result<Definition, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Some(error) = normalize_length(host, budget, heap, object, key, &mut update)? {
        return Ok(Definition::Error(error));
    }
    if heap.extensible(object)? && heap.own(host, budget, object, key)?.is_none() {
        pin!(heap.reserve(host, budget, 1, 0)).await?;
    }
    if heap.define(host, budget, object, key, update)? {
        Ok(Definition::Applied)
    } else {
        Ok(Definition::Rejected)
    }
}

/// ECMA-262 `ToPropertyDescriptor`. Invalid descriptor fields return
/// `None` for a guest `TypeError`. Inherited fields count as present.
pub fn to_descriptor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<Option<Partial>, Fault<H::Error>>
where
    H: HeapHost,
{
    match descriptor_read::read(host, budget, heap, object)? {
        Read::Complete(descriptor) => Ok(Some(descriptor)),
        Read::Invalid => Ok(None),
        // TODO(anp) migrate direct callers to resumable descriptor conversion.
        Read::Getter { .. } => Err(Fault::Unsupported),
    }
}

/// Convert the proposed value of an array's length before checking descriptor
/// compatibility. The target is the object receiving `[[DefineOwnProperty]]`.
/// A guest exception leaves the descriptor and heap unchanged.
pub fn normalize_length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    descriptor: &mut Partial,
) -> Result<Option<ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Change::Data {
        value: Some(value), ..
    } = &mut descriptor.change
    else {
        return Ok(None);
    };
    if !is_array_length(heap, object, key)? {
        return Ok(None);
    }
    // TODO(anp) route remaining direct callers through property_definition.
    if matches!(value, Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    let Some(number) = to_number(host, budget, heap, *value)? else {
        return Ok(Some(ErrorKind::Type));
    };
    let Some(length) = array_length(number) else {
        return Ok(Some(ErrorKind::Range));
    };
    *value = Value::Number(f64::from(length));
    Ok(None)
}

pub fn is_array_length<H>(
    heap: &Heap<H>,
    object: ObjectId,
    key: PropertyKey,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let PropertyKey::String(id) = key else {
        return Ok(false);
    };
    Ok(matches!(heap.kind(object)?, ObjectKind::Array { .. })
        && heap.string(id)? == b"length".map(u16::from))
}

/// ECMA-262 `FromPropertyDescriptor` for an existing, complete property.
/// Reserve `SLOTS` and `UNITS` first and call within a heap batch.
pub fn from_descriptor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    descriptor: Descriptor,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    let (first, second) = match descriptor.kind {
        Kind::Data { value, writable } => {
            (("value", value), ("writable", Value::Boolean(writable)))
        }
        Kind::Accessor { get, set } => (
            ("get", get.map_or(Value::Undefined, Value::Object)),
            ("set", set.map_or(Value::Undefined, Value::Object)),
        ),
    };
    for (name, value) in [
        first,
        second,
        ("enumerable", Value::Boolean(descriptor.enumerable)),
        ("configurable", Value::Boolean(descriptor.configurable)),
    ] {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(object)
}
