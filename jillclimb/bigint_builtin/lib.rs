//! `BigInt` built-ins over instance-local integers and strings.
#![no_std]
#![forbid(unsafe_code)]

use bigint::BigInt;
use bigint_store::{BigIntHost, BigInts};
use binary::to_integer_saturating;
use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_number;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::BigIntMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use value::{BigIntId, Value};

/// When a width is specified, only the final wrapped integer may enter
/// the store. Boolean and string inputs remain temporary until then.
struct Width {
    bits: usize,
    signed: bool,
}

/// ECMA-262 §21.2. Convert arguments in specification order. Guest
/// conversion errors remain distinct from terminal storage and budget faults.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: BigIntMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let first = call.arg(0);
    let value = match method {
        BigIntMethod::Constructor => {
            if let Value::Number(number) = first {
                let Some(id) = bigint_ops::from_number(host, budget, integers, number).await?
                else {
                    return Ok(BuiltinStep::Error(ErrorKind::Range));
                };
                Value::BigInt(id)
            } else {
                match to_bigint(host, budget, heap, integers, first).await? {
                    Ok(id) => Value::BigInt(id),
                    Err(error) => return Ok(BuiltinStep::Error(error)),
                }
            }
        }
        BigIntMethod::AsIntN | BigIntMethod::AsUintN => {
            let Some(number) = to_number(host, budget, heap, first)? else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let Some(bits) = Length::from_index(number) else {
                return Ok(BuiltinStep::Error(ErrorKind::Range));
            };
            // Even zero width requires converting the second argument.
            let width = Width {
                bits: bits.get(),
                signed: method == BigIntMethod::AsIntN,
            };
            match convert(host, budget, heap, integers, call.arg(1), Some(width)).await? {
                Ok(id) => Value::BigInt(id),
                Err(error) => return Ok(BuiltinStep::Error(error)),
            }
        }
        BigIntMethod::ValueOf | BigIntMethod::ToString | BigIntMethod::ToLocaleString => {
            let Some(id) = receiver(heap, call.receiver)? else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let integer = integers.get(id)?;
            if method == BigIntMethod::ValueOf {
                Value::BigInt(id)
            } else if method == BigIntMethod::ToString {
                let radix = if matches!(first, Value::Undefined) {
                    10
                } else {
                    let Some(number) = to_number(host, budget, heap, first)? else {
                        return Ok(BuiltinStep::Error(ErrorKind::Type));
                    };
                    let radix = to_integer_saturating(number);
                    if !(2..=36).contains(&radix) {
                        return Ok(BuiltinStep::Error(ErrorKind::Range));
                    }
                    u8::try_from(radix).map_err(|_| Fault::Overflow)?
                };
                Value::String(bigint_format::format(host, budget, heap, integer, radix).await?)
            } else {
                // TODO(anp) use Intl.NumberFormat for explicit locales and options.
                if !matches!(first, Value::Undefined) || !matches!(call.arg(1), Value::Undefined) {
                    return Err(Fault::Unsupported);
                }
                Value::String(bigint_format::english(host, budget, heap, integer).await?)
            }
        }
    };
    Ok(BuiltinStep::Return(value))
}

/// Primitive `ToBigUint64`. Signed views use the same 64 bits. The
/// caller must perform any object conversion with number hint first.
pub fn to_biguint64<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    primitive: Value,
) -> Result<Result<u64, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let bits = match primitive {
        Value::Undefined | Value::Null | Value::Number(_) | Value::Symbol(_) => {
            return Ok(Err(ErrorKind::Type));
        }
        Value::Boolean(value) => u64::from(value),
        Value::BigInt(id) => integers.bits64(id)?,
        Value::String(id) => {
            match bigint_convert::parse_u64(heap.string(id)?, &mut || {
                budget.charge(host, Resource::Fuel, 1)
            }) {
                Ok(bits) => bits,
                Err(bigint::Error::InvalidSyntax) => return Ok(Err(ErrorKind::Syntax)),
                Err(bigint::Error::Interrupted(cause)) => return Err(cause),
                Err(_) => return Err(Fault::InvalidState),
            }
        }
        Value::Object(_) => return Err(Fault::Unsupported),
    };
    Ok(Ok(bits))
}

/// The primitive part of `ToBigInt` for integer widths and typed storage.
/// Only the explicit `BigInt` function accepts a Number.
pub async fn to_bigint<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &mut BigInts<H>,
    primitive: Value,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    convert(host, budget, heap, integers, primitive, None).await
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &mut BigInts<H>,
    primitive: Value,
    width: Option<Width>,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let id = match primitive {
        Value::Undefined | Value::Null | Value::Number(_) | Value::Symbol(_) => {
            return Ok(Err(ErrorKind::Type));
        }
        Value::Boolean(boolean) => {
            let integer = if boolean { BigInt::ONE } else { BigInt::ZERO };
            if let Some(width) = width {
                bigint_ops::truncate(host, budget, integers, integer, width.bits, width.signed)
                    .await?
            } else {
                integers.intern(host, budget, integer).await?
            }
        }
        Value::String(id) => {
            let units = heap.string(id)?;
            let integer = if let Some(width) = width {
                bigint_ops::truncate_string(host, budget, integers, units, width.bits, width.signed)
                    .await?
            } else {
                bigint_ops::from_string(host, budget, integers, units).await?
            };
            return Ok(integer.ok_or(ErrorKind::Syntax));
        }
        Value::BigInt(id) => {
            if let Some(width) = width {
                bigint_ops::truncate(host, budget, integers, id, width.bits, width.signed).await?
            } else {
                integers.get(id)?;
                id
            }
        }
        // TODO(anp) resume after the VM performs ToPrimitive with number hint.
        Value::Object(_) => return Err(Fault::Unsupported),
    };
    Ok(Ok(id))
}

/// `ThisBigIntValue` inspects only the internal slot, without calling
/// conversion methods or following the receiver's prototype chain.
fn receiver<H>(heap: &Heap<H>, value: Value) -> Result<Option<BigIntId>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::BigInt(id) = value {
        return Ok(Some(id));
    }
    if let Value::Object(object) = value
        && let ObjectKind::BigInt(id) = heap.kind(object)?
    {
        return Ok(Some(id));
    }
    Ok(None)
}
