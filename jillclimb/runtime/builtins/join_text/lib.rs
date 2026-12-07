//! Assemble an Array or Iterator join from retained primitive spellings.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::Value;

/// The immutable string data of %String.prototype% is the empty string.
/// Reusing its handle leaves no temporary heap entry for a missing element.
pub fn empty<H>(heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let root = heap.intrinsic(Intrinsic::StringPrototype)?;
    let ObjectKind::String(id) = heap.kind(root)? else {
        return Err(Fault::InvalidState);
    };
    Ok(Value::String(id))
}

/// Check the measured UTF-16 width while filling unpublished storage.
pub async fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    separator: Value,
    width: usize,
    elements: &[Value],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let separator = Text::new(separator)?.ok_or(Fault::InvalidState)?;
    pin!(heap.reserve(host, budget, 1, width)).await?;
    let id = heap.create_string(host, budget, width, |strings, mut dest, budget| {
        let separator = separator.units(strings)?;
        for (index, &value) in elements.iter().enumerate() {
            budget.charge(host, Resource::Fuel, 1)?;
            if index != 0 {
                jillclimb_heap::copy(host, budget, separator, dest)?;
                dest = dest.get_mut(separator.len()..).ok_or(Fault::Capacity)?;
            }
            let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
            let units = text.units(strings)?;
            jillclimb_heap::copy(host, budget, units, dest)?;
            dest = dest.get_mut(units.len()..).ok_or(Fault::Capacity)?;
        }
        if !dest.is_empty() {
            return Err(Fault::InvalidState);
        }
        Ok(width)
    })?;
    Ok(Value::String(id))
}
