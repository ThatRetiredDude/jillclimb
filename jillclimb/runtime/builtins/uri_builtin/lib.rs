//! Global URI and legacy escape built-ins over realm strings.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::UriMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_uri::Operation;
use jillclimb_value::Value;

/// No string buffer or original arguments survive a guest callback.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    method: UriMethod,
    input: jillclimb_text_primitive::Resume,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: UriMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let step = pin!(jillclimb_text_primitive::begin(
        host,
        budget,
        heap,
        call.arg(0)
    ))
    .await?;
    pin!(converted(host, budget, heap, method, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_text_primitive::resume(
        host, budget, heap, next.input, result
    ))
    .await?;
    pin!(converted(host, budget, heap, next.method, step)).await
}

/// Direct dispatch is limited to inputs that never request another call.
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
    let arg = call.arg(0);
    if call.new_target.is_none()
        && (matches!(arg, Value::Object(_)) || matches!(arg, Value::BigInt(id) if id.index() != 0))
    {
        budget.check(host)?;
        return Err(Fault::Unsupported);
    }
    let CallStep::Complete(result) = pin!(begin(host, budget, heap, method, call)).await? else {
        return Err(Fault::Unsupported);
    };
    Ok(result)
}

async fn converted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: UriMethod,
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|input| Resume { method, input }));
    };
    let Some(text) = Text::new(value)? else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let op = match method {
        UriMethod::EncodeUri => Operation::EncodeUri,
        UriMethod::EncodeUriComponent => Operation::EncodeUriComponent,
        UriMethod::DecodeUri => Operation::DecodeUri,
        UriMethod::DecodeUriComponent => Operation::DecodeUriComponent,
        UriMethod::Escape => Operation::Escape,
        UriMethod::Unescape => Operation::Unescape,
    };
    let units = text.units(heap.strings()?)?;
    let mut size = 0usize;
    let mut single = None;
    let mut input = op.transform(units);
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        match input.next_chunk() {
            Ok(Some(chunk)) => {
                size = size.checked_add(chunk.len()).ok_or(Fault::Overflow)?;
                if size == 1 {
                    single = chunk.first().copied();
                }
            }
            Ok(None) => break,
            Err(_) => return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Uri))),
        }
    }
    // Every changed chunk strictly grows on encoding and shrinks on
    // decoding. Equal total lengths after validation imply identical text.
    if size == units.len() && matches!(value, Value::String(_)) {
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    }
    if size == 1 {
        let unit = single.ok_or(Fault::InvalidState)?;
        let id = heap.intern(host, budget, &[unit])?;
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))));
    }
    pin!(heap.reserve(host, budget, 1, size)).await?;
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
    Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))))
}
