//! One ordered Temporal field read. Each getter and coercion may suspend
//! while the VM invokes guest code on its own frame stack.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::HeapHost;
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_temporal_object::Context;
use jillclimb_value::{ObjectId, Value};

/// A request is fully resolved before the next field is requested.
#[derive(Clone, Copy, Debug)]
pub enum Request {
    Property(ObjectId, &'static str, Cast),
    /// An unbranded instant-like object uses `ToPrimitive` with a string hint.
    String(ObjectId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cast {
    Raw,
    /// Leave the Number conversion to the field's integer operation.
    Number,
    Text,
    /// `ToPrimitive` with a string hint, then require a String.
    StrictString,
    /// Preserve an actual Number. All other supplied values use `ToString`.
    Digits,
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Getter(Cast),
    Primitive(Cast, jillclimb_primitive::Resume),
}

pub async fn begin<H>(
    cx: &mut Context<'_, H>,
    request: Request,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    cx.budget.charge(cx.host, Resource::Fuel, 1)?;
    let (object, name, cast) = match request {
        Request::Property(id, key, cast) => (id, key, cast),
        Request::String(id) => {
            return pin!(convert(cx, Cast::StrictString, Value::Object(id))).await;
        }
    };
    let mut scratch = [0; "fractionalSecondDigits".len()];
    let units = scratch.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
    for (unit, byte) in units.iter_mut().zip(name.bytes()) {
        *unit = u16::from(byte);
    }
    let step = pin!(jillclimb_proxy_trap::read_named(
        cx.host, cx.budget, cx.heap, object, units
    ))
    .await?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        return pin!(convert(cx, cast, value)).await;
    }
    Ok(step.map_resume(|()| Resume::Getter(cast)))
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match next {
        Resume::Getter(cast) => pin!(convert(cx, cast, value)).await,
        Resume::Primitive(cast, next) => {
            let step = pin!(jillclimb_primitive::resume(
                cx.host,
                cx.budget,
                cx.heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(converted(cx, cast, step)).await
        }
    }
}

async fn convert<H>(
    cx: &mut Context<'_, H>,
    cast: Cast,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if cast == Cast::Raw
        || matches!(value, Value::Undefined)
        || (cast == Cast::Digits && matches!(value, Value::Number(_)))
    {
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    }
    let hint = if cast == Cast::Number {
        Hint::Number
    } else {
        Hint::String
    };
    let step = pin!(jillclimb_primitive::begin(
        cx.host, cx.budget, cx.heap, value, hint
    ))
    .await?;
    pin!(converted(cx, cast, step)).await
}

async fn converted<H>(
    cx: &mut Context<'_, H>,
    cast: Cast,
    step: CallStep<jillclimb_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|next| Resume::Primitive(cast, next)));
    };
    let outcome = match (cast, value) {
        // Coercing an object to undefined cannot trigger an optional default.
        (Cast::Number, Value::Undefined) => BuiltinStep::Return(Value::Number(f64::NAN)),
        (Cast::Number, _) | (_, Value::String(_)) => BuiltinStep::Return(value),
        (Cast::StrictString, _) => BuiltinStep::Error(ErrorKind::Type),
        (Cast::Text | Cast::Digits, _) => {
            let CallStep::Complete(outcome) = pin!(jillclimb_operand::begin_string(
                cx.host,
                cx.budget,
                cx.heap,
                cx.integers,
                value
            ))
            .await?
            else {
                return Err(Fault::InvalidState);
            };
            outcome
        }
        (Cast::Raw, _) => return Err(Fault::InvalidState),
    };
    Ok(CallStep::Complete(outcome))
}
