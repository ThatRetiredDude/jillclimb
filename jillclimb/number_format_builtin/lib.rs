//! Realm storage and locale resolution for ECMA-402 number formatting.
#![no_std]
#![forbid(unsafe_code)]

use call::BuiltinStep;
use heap::{Heap, HeapHost};
use number_localize::Localized;
use number_round::WIDTH;
use policy::{Budget, Fault, Resource};
use value::Value;

/// `Number.prototype.toLocaleString` after `ThisNumberValue`.
pub async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    number: f64,
    locales: Value,
    options: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let resolved = match number_options::resolve(host, budget, heap, locales, options).await? {
        Ok(resolved) => resolved,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    let mut digits = [0; WIDTH];
    let formatted = Localized::number(number, resolved.options, &mut digits)
        .map_err(|_| Fault::InvalidState)?;
    string(host, budget, heap, formatted).await
}

async fn string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatted: Localized<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut count = 0_usize;
    formatted.parts(|_, text| {
        budget.charge(host, Resource::Fuel, 1)?;
        count = count
            .checked_add(text.encode_utf16().count())
            .ok_or(Fault::Overflow)?;
        Ok(())
    })?;
    heap.reserve(host, budget, 1, count).await?;
    let id = heap.create_string(host, budget, count, |_, dest, budget| {
        let mut units = dest.iter_mut();
        formatted.parts(|_, text| {
            for code in text.encode_utf16() {
                budget.charge(host, Resource::Fuel, 1)?;
                *units.next().ok_or(Fault::Capacity)? = code;
            }
            Ok(())
        })?;
        if units.len() != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(count)
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}
