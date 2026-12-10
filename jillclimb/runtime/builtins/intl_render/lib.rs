//! Size and stage localized parts without publishing partial results.
//! Sizing and copying text poll the budget and can fail structural checks.
//! Only the surrounding heap operations need to carry a host error payload.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_heap::{Batch, Heap, HeapHost};
use jillclimb_intl_part::Part;
use jillclimb_intl_record::{Data, PartField, Parts, Size};
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_value::Value;

/// Both visits must emit the same sequence. Text labels are bounded;
/// numeric fields can be arbitrarily long, already-prepared UTF-16.
pub trait Pattern {
    type Field: Into<PartField>;

    fn visit<E>(
        &self,
        emit: impl FnMut(&'static str, Part<'_>, Self::Field) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>>;
}

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Text,
    Parts,
}

/// Publish the result of a formatter that has no outstanding reservations.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pattern: &impl Pattern,
    output: Output,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let (batch, value) = pin!(stage(host, budget, heap, pattern, output)).await?;
    budget.check(host)?;
    batch.commit();
    Ok(value)
}

/// The caller releases any scratch, checks cancellation and commits the
/// batch. Dropping the guard instead discards the result, including keys.
pub async fn stage<'a, H>(
    host: &H,
    budget: &mut Budget,
    heap: &'a mut Heap<H>,
    pattern: &impl Pattern,
    output: Output,
) -> Result<(Batch<'a, H>, Value), Fault<H::Error>>
where
    H: HeapHost,
{
    let size = measure(host, budget, pattern, output).map_err(Fault::widen)?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let value = render(host, budget, &mut batch, pattern, output, size)?;
    Ok((batch, value))
}

const fn data(part: Part<'_>) -> Data<'_> {
    match part {
        Part::Text(text) => Data::String(text),
        Part::Digits(units) => Data::Units(units),
    }
}

fn measure(
    host: &impl Host,
    budget: &mut Budget,
    pattern: &impl Pattern,
    output: Output,
) -> Result<Size, Fault<Infallible>> {
    let mut size = match output {
        Output::Text => Size { slots: 1, units: 0 },
        Output::Parts => Size::array(),
    };
    pattern.visit(|kind, part, field| {
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        if matches!(output, Output::Parts) {
            return size.part(kind, data(part), field);
        }
        let len = match part {
            Part::Text(text) => text
                .chars()
                .try_fold(0_usize, |len, ch| len.checked_add(ch.len_utf16()))
                .ok_or(Fault::Overflow)?,
            Part::Digits(units) => units.len(),
        };
        size.units = size.units.checked_add(len).ok_or(Fault::Overflow)?;
        Ok(())
    })?;
    Ok(size)
}

fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pattern: &impl Pattern,
    output: Output,
    size: Size,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(output, Output::Parts) {
        let parts = Parts::new(host, budget, heap)?;
        pattern
            .visit(|kind, part, field| parts.push(host, budget, heap, kind, data(part), field))?;
        return Ok(parts.value());
    }
    let id = heap.create_string(host, budget, size.units, |_, dest, budget| {
        let mut units = dest.iter_mut();
        let result = pattern.visit(|_, part, _| {
            let mut write = |code| {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
                *units.next().ok_or(Fault::Capacity)? = code;
                Ok(())
            };
            match part {
                Part::Text(text) => {
                    for code in text.encode_utf16() {
                        write(code)?;
                    }
                }
                Part::Digits(text) => {
                    for &code in text {
                        write(code)?;
                    }
                }
            }
            Ok(())
        });
        result.map_err(Fault::widen)?;
        if units.len() != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(size.units)
    })?;
    Ok(Value::String(id))
}
