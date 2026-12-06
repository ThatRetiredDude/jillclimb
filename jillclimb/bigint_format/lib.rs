//! Intern `BigInt` text in the running realm.
#![no_std]
#![forbid(unsafe_code)]

use bigint::{BigInt, Error};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use value::StringId;

/// Shared by `ToString` and `BigInt.prototype.toString`. The caller checks
/// the guest radix before narrowing it to a byte.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
    radix: u8,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let capacity = match bigint_convert::format_capacity(value, radix) {
        Ok(len) => len,
        Err(Error::SizeOverflow) => return Err(Fault::Overflow),
        Err(_) => return Err(Fault::InvalidState),
    };
    heap.reserve(host, budget, 1, capacity).await?;
    heap.create_string(host, budget, capacity, |_, output, budget| {
        let mut tick = || budget.charge(host, Resource::Fuel, 1);
        match bigint_convert::format(value, radix, output, &mut tick) {
            Ok(text) => Ok(text.len()),
            Err(Error::Interrupted(cause)) => Err(cause),
            Err(Error::SizeOverflow) => Err(Fault::Overflow),
            Err(Error::Capacity) => Err(Fault::Capacity),
            Err(_) => Err(Fault::InvalidState),
        }
    })
}
