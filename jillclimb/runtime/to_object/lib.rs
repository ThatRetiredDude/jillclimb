//! ECMAScript conversion of primitives to fresh wrapper objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, Value};

/// A getter must run in a guest frame with the new target as its receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Prototype {
    Ready(ObjectId),
    Getter(ObjectId),
}

enum Conversion {
    Existing(Option<ObjectId>),
    Wrapper(ObjectKind, ObjectId),
}

impl Conversion {
    fn prepare<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(value)?;
        let (kind, prototype) = match value {
            Value::Undefined | Value::Null => return Ok(Self::Existing(None)),
            Value::Object(object) => return Ok(Self::Existing(Some(object))),
            Value::Boolean(value) => (ObjectKind::Boolean(value), Intrinsic::BooleanPrototype),
            Value::Number(value) => (ObjectKind::Number(value), Intrinsic::NumberPrototype),
            Value::String(id) => (ObjectKind::String(id), Intrinsic::StringPrototype),
            Value::BigInt(id) => (ObjectKind::BigInt(id), Intrinsic::BigIntPrototype),
            Value::Symbol(id) => (ObjectKind::Symbol(id), Intrinsic::SymbolPrototype),
        };

        Ok(Self::Wrapper(kind, heap.intrinsic(prototype)?))
    }

    fn complete<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<ObjectId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Existing(id) => Ok(id),
            Self::Wrapper(kind, prototype) => Ok(Some(heap.create_object(
                host,
                budget,
                kind,
                Some(prototype),
            )?)),
        }
    }
}

/// ECMA-262 `ToObject`. The caller raises a guest `TypeError` on `None`.
/// Wrappers use the current realm's intrinsic prototypes even when globals
/// have been overwritten.
pub async fn to_object<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let conversion = Conversion::prepare(host, budget, heap, value)?;
    if matches!(conversion, Conversion::Wrapper(..)) {
        pin!(heap.reserve(host, budget, 1, 0)).await?;
    }
    conversion.complete(host, budget, heap)
}

/// `ToObject` inside a pre-reserved heap transaction. A primitive
/// wrapper requires one slot and rolls back with the caller's batch.
pub fn to_object_in<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    Conversion::prepare(host, budget, heap, value)?.complete(host, budget, heap)
}

/// Return the intrinsic prototype of a primitive wrapper without
/// publishing an object. Nullish values and existing objects have no wrapper.
pub fn wrapper_prototype<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    match Conversion::prepare(host, budget, heap, value)? {
        Conversion::Existing(_) => Ok(None),
        Conversion::Wrapper(_, prototype) => Ok(Some(prototype)),
    }
}

/// Begin `GetPrototypeFromConstructor` in a single realm. The caller
/// establishes constructability and propagates any throw from the getter.
pub fn prototype<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    constructor: ObjectId,
    default: Intrinsic,
) -> Result<Prototype, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(Value::Object(constructor))?;
    let name = b"prototype".map(u16::from);
    let descriptor = heap.lookup_units(host, budget, constructor, &name)?;
    let value = match descriptor.map(|d| d.kind) {
        Some(Kind::Data { value, .. }) => value,
        Some(Kind::Accessor {
            get: Some(callee), ..
        }) => return Ok(Prototype::Getter(callee)),
        Some(Kind::Accessor { get: None, .. }) | None => Value::Undefined,
    };
    let proto = prototype_value(heap, value, default)?;
    budget.check(host)?;
    Ok(Prototype::Ready(proto))
}

/// Resolve a data value or the successful return of a prototype getter.
pub fn prototype_value<H>(
    heap: &Heap<H>,
    value: Value,
    default: Intrinsic,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(value)?;
    if let Value::Object(id) = value {
        Ok(id)
    } else {
        heap.intrinsic(default)
    }
}

/// Direct callers can only resolve a prototype without guest callbacks.
pub fn get_prototype_from_constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    constructor: ObjectId,
    default: Intrinsic,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    match prototype(host, budget, heap, constructor, default)? {
        Prototype::Ready(id) => Ok(id),
        // TODO(anp) migrate remaining constructors to the resumable interface.
        Prototype::Getter(_) => Err(Fault::Unsupported),
    }
}
