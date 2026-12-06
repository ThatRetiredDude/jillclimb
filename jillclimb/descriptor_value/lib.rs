//! Conversion between ECMAScript property descriptors and guest objects.
#![no_std]
#![forbid(unsafe_code)]

use call::ErrorKind;
use coerce::{to_boolean, to_number};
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
    heap.reserve(host, budget, SLOTS, UNITS).await?;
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
    let Some(mut update) = to_descriptor(host, budget, heap, attributes)? else {
        return Ok(Definition::Error(ErrorKind::Type));
    };
    if let Some(error) = normalize_length(host, budget, heap, object, key, &mut update)? {
        return Ok(Definition::Error(error));
    }
    if heap.extensible(object)? && heap.own(host, budget, object, key)?.is_none() {
        heap.reserve(host, budget, 1, 0).await?;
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
    heap.check_value(Value::Object(object))?;
    let mut read = |name: &[u16]| {
        let Some(id) = heap.find(host, budget, name)? else {
            return Ok(None);
        };
        let Some(field) = heap.lookup(host, budget, object, PropertyKey::String(id))? else {
            return Ok(None);
        };
        match field.kind {
            Kind::Data { value, .. } => Ok(Some(value)),
            Kind::Accessor { get: None, .. } => Ok(Some(Value::Undefined)),
            // TODO(anp) resume descriptor conversion after calling the getter in the VM.
            Kind::Accessor { get: Some(_), .. } => Err(Fault::Unsupported),
        }
    };
    let flag = |field: Option<Value>| field.map(|value| to_boolean(heap, value)).transpose();
    let enumerable = flag(read(&b"enumerable".map(u16::from))?)?;
    let configurable = flag(read(&b"configurable".map(u16::from))?)?;
    let value = read(&b"value".map(u16::from))?;
    let writable = flag(read(&b"writable".map(u16::from))?)?;
    let mut get = None;
    let mut set = None;
    for (name, slot) in [(b"get", &mut get), (b"set", &mut set)] {
        let Some(field) = read(&name.map(u16::from))? else {
            continue;
        };
        if let Value::Object(id) = field {
            if !heap.kind(id)?.is_callable() {
                return Ok(None);
            }
            *slot = Some(Some(id));
        } else if matches!(field, Value::Undefined) {
            *slot = Some(None);
        } else {
            return Ok(None);
        }
    }
    // Reject mixed properties only after both accessors have been read.
    let change = if get.is_some() || set.is_some() {
        if value.is_some() || writable.is_some() {
            return Ok(None);
        }
        Change::Accessor { get, set }
    } else if value.is_some() || writable.is_some() {
        Change::Data { value, writable }
    } else {
        Change::Generic
    };
    Ok(Some(Partial {
        enumerable,
        configurable,
        change,
    }))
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
    let PropertyKey::String(id) = key else {
        return Ok(None);
    };
    if !matches!(heap.kind(object)?, ObjectKind::Array { .. })
        || heap.string(id)? != b"length".map(u16::from)
    {
        return Ok(None);
    }
    // TODO(anp) resume both independently observable conversions for objects.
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
