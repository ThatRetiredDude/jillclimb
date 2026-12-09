//! `String.prototype.split` with a primitive separator.

#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Strings};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Host, Stop};
use jillclimb_property::Descriptor;
use jillclimb_strings::Search;
use jillclimb_value::{PropertyKey, Value};

#[derive(Clone, Copy)]
struct Split {
    next: usize,
    remaining: u32,
}

impl Split {
    async fn range<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        input: &Text,
        separator: Option<&Text>,
    ) -> Result<Option<Range<usize>>, Fault<H::Error>>
    where
        H: Host,
    {
        if self.remaining == 0 {
            return Ok(None);
        }
        budget.charge_fuel(host, 1).await?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
        let source = input.units(strings)?;
        let start = self.next;
        if let Some(separator) = separator {
            let needle = separator.units(strings)?;
            if needle.is_empty() {
                if start == source.len() {
                    return Ok(None);
                }
                self.next = start.checked_add(1).ok_or(Fault::Overflow)?;
                return Ok(Some(start..self.next));
            }
            let position = i64::try_from(start).map_err(|_| Fault::Overflow)?;
            if let Some(pos) = pin!(jillclimb_strings::Text::new(source).find(
                Search::IndexOf,
                needle,
                position,
                host,
                budget
            ))
            .await
            .map_err(Stop::fault)?
            {
                self.next = pos.checked_add(needle.len()).ok_or(Fault::Overflow)?;
                return Ok(Some(start..pos));
            }
        }
        self.remaining = 0;
        Ok(Some(start..source.len()))
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let separator = call.arg(0);
    // The resumable caller handles symbol dispatch and object coercion.
    if matches!(separator, Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    let Some(input) = Text::new(call.receiver)? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let separator = (!matches!(separator, Value::Undefined)).then_some(separator);
    pin!(split(host, budget, heap, input, separator, call.arg(1))).await
}

/// Split a converted subject. An originally undefined separator is
/// absent even when an object converting to undefined would match.
pub async fn split<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: Text,
    separator: Option<Value>,
    limit: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let limit = if matches!(limit, Value::Undefined) {
        u32::MAX
    } else {
        budget.charge_fuel(host, 1).await?;
        let Some(number) = jillclimb_coerce::to_number(host, budget, heap, limit)? else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        jillclimb_binary::to_uint32(number)
    };
    // ToString(separator) precedes even the zero-limit return.
    let separator = if let Some(separator) = separator {
        budget.charge_fuel(host, 1).await?;
        let Some(text) = Text::new(separator)? else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        Some(text)
    } else {
        None
    };

    let mut split = Split {
        next: 0,
        remaining: limit,
    };
    let mut scan = split;
    let mut units = 0usize;
    let mut count = 0usize;
    let strings = heap.strings()?;
    while let Some(range) =
        pin!(scan.range(host, budget, strings, &input, separator.as_ref())).await?
    {
        let mut buf = [0; 20];
        let key = jillclimb_heap::index_units(count, &mut buf).ok_or(Fault::Overflow)?;
        units = units.checked_add(range.len()).ok_or(Fault::Overflow)?;
        units = units.checked_add(key.len()).ok_or(Fault::Overflow)?;
        count = count.checked_add(1).ok_or(Fault::Overflow)?;
    }
    // One object, then a substring, index string and property per element.
    let slots = count
        .checked_mul(3)
        .and_then(|n| n.checked_add(1))
        .ok_or(Fault::Overflow)?;
    let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let array = batch.create_object(
        host,
        budget,
        ObjectKind::Array {
            length: 0,
            writable: true,
        },
        Some(prototype),
    )?;
    for index in 0..count {
        let range = pin!(split.range(host, budget, batch.strings()?, &input, separator.as_ref()))
            .await?
            .ok_or(Fault::InvalidState)?;
        let element = batch.create_string(host, budget, range.len(), |strings, dest, budget| {
            let source = input
                .units(strings)?
                .get(range)
                .ok_or(Fault::InvalidState)?;
            jillclimb_heap::copy(host, budget, source, dest)?;
            Ok(source.len())
        })?;
        let index = u32::try_from(index).map_err(|_| Fault::Overflow)?;
        let key = PropertyKey::String(batch.intern_index(host, budget, index)?);
        if !batch.define(
            host,
            budget,
            array,
            key,
            Descriptor::data(Value::String(element)).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(array)))
}
