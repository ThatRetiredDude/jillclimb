//! Cached Intl format and compare functions reference their owning instance.

#![no_std]

use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, Value};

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
    let (ObjectKind::Collator { bound, .. }
    | ObjectKind::DateTimeFormat { bound, .. }
    | ObjectKind::NumberFormat { bound, .. }) = heap.kind(formatter)?
    else {
        return Err(Fault::InvalidState);
    };
    if let Some(function) = bound {
        if heap.kind(function)? != ObjectKind::FormatFunction(formatter) {
            return Err(Fault::InvalidState);
        }
        return Ok(function);
    }
    let prototype = heap.intrinsic(Intrinsic::FunctionPrototype)?;
    // One function, two properties, their names and the empty name value.
    pin!(heap.reserve(host, budget, 6, 10)).await?;
    let mut binding = heap.format_binding(host, budget, formatter, Some(prototype))?;
    let empty = binding.intern_str("")?;
    for (key, value) in [
        ("length", Value::Number(binding.length())),
        ("name", Value::String(empty)),
    ] {
        let descriptor = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Data {
                value,
                writable: false,
            },
        };
        binding.define(key, descriptor)?;
    }
    binding.commit()
}
