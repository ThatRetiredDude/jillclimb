//! ECMAScript conversion of primitives to fresh wrapper objects.
#![no_std]
#![forbid(unsafe_code)]

use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use property::Kind;
use value::{ObjectId, PropertyKey, Value};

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
        heap.reserve(host, budget, 1, 0).await?;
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

/// ECMA-262 `GetPrototypeFromConstructor` in a single realm.
/// The caller has established that `constructor` is constructable.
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
    budget.check(host)?;
    heap.check_value(Value::Object(constructor))?;
    if let Some(key) = heap.find(host, budget, &b"prototype".map(u16::from))?
        && let Some(descriptor) =
            heap.lookup(host, budget, constructor, PropertyKey::String(key))?
    {
        match descriptor.kind {
            Kind::Data {
                value: Value::Object(proto),
                ..
            } => return Ok(proto),
            // TODO(anp) resume construction after calling the prototype getter.
            Kind::Accessor { get: Some(_), .. } => return Err(Fault::Unsupported),
            Kind::Data { .. } | Kind::Accessor { get: None, .. } => {}
        }
    }
    heap.intrinsic(default)
}
