//! Cached Intl format and compare functions reference their owning instance.

#![no_std]

use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Each getter verifies its particular receiver brand first. A
/// formatter and its cached callable must point to one another.
pub async fn bound<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut kind = heap.kind(formatter)?;
    let (bound, length) = if let ObjectKind::Collator { bound, .. } = &mut kind {
        (bound, 2.0)
    } else if let ObjectKind::DateTimeFormat { bound, .. }
    | ObjectKind::NumberFormat { bound, .. } = &mut kind
    {
        (bound, 1.0)
    } else {
        return Err(Fault::InvalidState);
    };
    if let Some(function) = *bound {
        if heap.kind(function)? != ObjectKind::FormatFunction(formatter) {
            return Err(Fault::InvalidState);
        }
        return Ok(function);
    }
    let prototype = heap.intrinsic(Intrinsic::FunctionPrototype)?;
    // One function, two properties, their names and the empty name value.
    pin!(heap.reserve(host, budget, 6, 10)).await?;
    let mut batch = heap.batch();
    let function = batch.create_object(
        host,
        budget,
        ObjectKind::FormatFunction(formatter),
        Some(prototype),
    )?;
    let empty = batch.intern_str(host, budget, "")?;
    for (key, value) in [
        ("length", Value::Number(length)),
        ("name", Value::String(empty)),
    ] {
        let key = PropertyKey::String(batch.intern_str(host, budget, key)?);
        let descriptor = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Data {
                value,
                writable: false,
            },
        };
        if !batch.define(host, budget, function, key, descriptor.into())? {
            return Err(Fault::InvalidState);
        }
    }
    *bound = Some(function);
    batch.commit_kind(host, budget, formatter, kind)?;
    Ok(function)
}
