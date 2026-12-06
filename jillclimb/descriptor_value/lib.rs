//! Conversion between ECMAScript property descriptors and guest objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use coerce::to_number;
use descriptor_read::Read;
use heap::{Heap, HeapHost, ObjectKind, PropertyRead};
use intrinsic::{Intrinsic, ReflectMethod};
use length::array_length;
use policy::{Budget, Fault};
use property::{Change, Descriptor, Partial};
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

/// Only a descriptor passed to guest code inherits from Object.prototype.
/// Internal descriptors pass through an original Reflect method and must
/// not pick up inherited fields during its `ToPropertyDescriptor` step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exposure {
    Guest,
    Internal,
}

/// These objects cannot answer all own-property operations from an
/// ordinary heap slot. Use the VM's internal-method dispatch instead.
pub const fn requires_dispatch(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::Proxy { .. }
            | ObjectKind::TypedArray { .. }
            | ObjectKind::ModuleNamespace { .. }
    )
}

/// Resolve an own descriptor into a fresh ordinary object or undefined.
/// No fields are published if storage or cancellation checks fail.
pub async fn get_own<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let descriptor = match heap.read_own(host, budget, object, key)? {
        PropertyRead::Absent => return Ok(BuiltinStep::Return(Value::Undefined)),
        PropertyRead::Uninitialized => return Ok(BuiltinStep::Error(ErrorKind::Reference)),
        PropertyRead::Present(desc) => desc,
    };
    let id = pin!(publish(
        host,
        budget,
        heap,
        descriptor.into(),
        Exposure::Guest
    ))
    .await?;
    Ok(BuiltinStep::Return(Value::Object(id)))
}

/// Publish exactly the requested fields in `FromPropertyDescriptor` order.
pub async fn publish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    update: Partial,
    exposure: Exposure,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, SLOTS, UNITS)).await?;
    let mut batch = heap.batch();
    let result = stage(host, budget, &mut batch, update, exposure)?;
    budget.check(host)?;
    batch.commit();
    Ok(result)
}

/// Schedule a checked internal definition. Keep the sparse attributes
/// private to the original Reflect method and roll them back on failure.
pub async fn request<H, R>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    update: Partial,
    resume: R,
) -> Result<CallStep<R>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    let target = Value::Object(object);
    let name = key_list::as_value(key);
    heap.check_value(target)?;
    heap.check_value(name)?;
    pin!(heap.reserve(host, budget, SLOTS, UNITS)).await?;
    let mut batch = heap.batch();
    let attributes = stage(host, budget, &mut batch, update, Exposure::Internal)?;
    let step = proxy_trap::reflect(
        &batch,
        ReflectMethod::DefineProperty,
        Arguments::Three([target, name, Value::Object(attributes)]),
        resume,
    )?;
    budget.check(host)?;
    batch.commit();
    Ok(step)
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
    // Namespace definitions inspect the live export *after* converting all
    // requested fields. Even a generic descriptor can encounter the TDZ.
    if matches!(heap.kind(object)?, ObjectKind::ModuleNamespace { .. })
        && matches!(
            heap.read_own(host, budget, object, key)?,
            PropertyRead::Uninitialized
        )
    {
        return Ok(Definition::Error(ErrorKind::Reference));
    }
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
        Read::Getter { .. } | Read::Intercept(_) => Err(Fault::Unsupported),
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
    stage(host, budget, heap, descriptor.into(), Exposure::Guest)
}

fn stage<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    update: Partial,
    exposure: Exposure,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = match exposure {
        Exposure::Guest => Some(heap.intrinsic(Intrinsic::ObjectPrototype)?),
        Exposure::Internal => None,
    };
    // Check handles before creating the object or interning any field names.
    let (first, second) = match update.change {
        Change::Generic => (("value", None), ("writable", None)),
        Change::Data { value, writable } => {
            if let Some(value) = value {
                heap.check_value(value)?;
            }
            (("value", value), ("writable", writable.map(Value::Boolean)))
        }
        Change::Accessor { get, set } => {
            for id in [get.flatten(), set.flatten()].into_iter().flatten() {
                if !heap.kind(id)?.is_callable() {
                    return Err(Fault::InvalidState);
                }
            }
            let value = |id: Option<ObjectId>| id.map_or(Value::Undefined, Value::Object);
            (("get", get.map(value)), ("set", set.map(value)))
        }
    };
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, prototype)?;
    for (name, value) in [
        first,
        second,
        ("enumerable", update.enumerable.map(Value::Boolean)),
        ("configurable", update.configurable.map(Value::Boolean)),
    ] {
        let Some(value) = value else { continue };
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(object)
}
