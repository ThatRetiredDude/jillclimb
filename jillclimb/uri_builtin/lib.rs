//! Global URI and legacy escape built-ins over realm strings.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost};
use intrinsic::UriMethod;
use policy::{Budget, Fault, Resource};
use uri::Operation;
use value::Value;

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: UriMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let Some(text) = Text::new(call.arg(0))? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let op = match method {
        UriMethod::EncodeUri => Operation::EncodeUri,
        UriMethod::EncodeUriComponent => Operation::EncodeUriComponent,
        UriMethod::DecodeUri => Operation::DecodeUri,
        UriMethod::DecodeUriComponent => Operation::DecodeUriComponent,
        UriMethod::Escape => Operation::Escape,
        UriMethod::Unescape => Operation::Unescape,
    };
    let mut size = 0usize;
    let mut input = op.transform(text.units(heap.strings()?)?);
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        match input.next_chunk() {
            Ok(Some(chunk)) => size = size.checked_add(chunk.len()).ok_or(Fault::Overflow)?,
            Ok(None) => break,
            Err(_) => return Ok(BuiltinStep::Error(ErrorKind::Uri)),
        }
    }
    heap.reserve(host, budget, 1, size).await?;
    let id = heap.create_string(host, budget, size, |strings, mut tail, budget| {
        let mut input = op.transform(text.units(strings)?);
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            // The first pass validated this immutable string.
            let Some(chunk) = input.next_chunk().map_err(|_| Fault::InvalidState)? else {
                break;
            };
            let (dest, rest) = tail
                .split_at_mut_checked(chunk.len())
                .ok_or(Fault::Capacity)?;
            dest.copy_from_slice(chunk);
            tail = rest;
        }
        if !tail.is_empty() {
            return Err(Fault::InvalidState);
        }
        Ok(size)
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}
