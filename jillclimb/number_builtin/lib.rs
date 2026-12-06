//! Number constructor, predicates, text conversion and prototype methods.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, ascii_string, to_number};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, NumberMethod};
use policy::{Budget, Fault, Resource};
use to_object::get_prototype_from_constructor;
use value::{BigIntId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: NumberMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != NumberMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    let first = call.arg(0);
    let predicate = match method {
        NumberMethod::Constructor => return constructor(host, budget, heap, call).await,
        NumberMethod::ParseFloat | NumberMethod::ParseInt => {
            // ToString precedes ToInt32, even for an empty or invalid string.
            let Some(text) = Text::new(first)? else {
                return Ok(TYPE_ERROR);
            };
            let units = text.units(heap.strings()?)?;
            let number = if method == NumberMethod::ParseInt {
                let Some(radix) = to_number(host, budget, heap, call.arg(1))? else {
                    return Ok(TYPE_ERROR);
                };
                number_parse::parse_int(units, binary::to_int32(radix), || {
                    budget.charge(host, Resource::Fuel, 1)
                })?
            } else {
                number_parse::parse_float(units, || budget.charge(host, Resource::Fuel, 1))?
            };
            return Ok(BuiltinStep::Return(Value::Number(number)));
        }
        NumberMethod::GlobalIsFinite | NumberMethod::GlobalIsNaN => {
            let Some(number) = to_number(host, budget, heap, first)? else {
                return Ok(TYPE_ERROR);
            };
            if method == NumberMethod::GlobalIsFinite {
                number.is_finite()
            } else {
                number.is_nan()
            }
        }
        NumberMethod::IsFinite => matches!(first, Value::Number(n) if n.is_finite()),
        NumberMethod::IsNaN => matches!(first, Value::Number(n) if n.is_nan()),
        NumberMethod::IsInteger => matches!(first, Value::Number(n) if is_integer(n)),
        NumberMethod::IsSafeInteger => {
            matches!(first, Value::Number(n) if n.abs() <= MAX_SAFE_INTEGER && is_integer(n))
        }
        NumberMethod::ValueOf
        | NumberMethod::ToLocaleString
        | NumberMethod::ToString
        | NumberMethod::ToExponential
        | NumberMethod::ToFixed
        | NumberMethod::ToPrecision => {
            let Some(number) = this_number_value(heap, call.receiver)? else {
                return Ok(TYPE_ERROR);
            };
            if method == NumberMethod::ValueOf {
                return Ok(BuiltinStep::Return(Value::Number(number)));
            }
            if method == NumberMethod::ToLocaleString {
                // TODO(anp) delegate to Intl.NumberFormat when available.
                return Err(Fault::Unsupported);
            }
            // Coerce after checking the receiver and before inspecting its
            // finiteness. Undefined is distinct from NaN for optional counts.
            let count = if matches!(first, Value::Undefined) {
                None
            } else {
                let Some(count) = to_number(host, budget, heap, first)? else {
                    return Ok(TYPE_ERROR);
                };
                Some(count)
            };
            let mut bytes;
            let formatted;
            let text = if method == NumberMethod::ToString {
                let base = binary::to_integer_saturating(count.unwrap_or(10.0));
                let Ok(radix @ 2..=36) = u8::try_from(base) else {
                    return Ok(RANGE_ERROR);
                };
                bytes = [0; number::MAX_RADIX_LEN];
                number::radix(number, radix, &mut bytes).map_err(|_| Fault::InvalidState)?
            } else {
                let result = if method == NumberMethod::ToFixed {
                    number_format::fixed(number, count)
                } else if method == NumberMethod::ToExponential {
                    number_format::exponential(number, count)
                } else {
                    number_format::precision(number, count)
                };
                formatted = match result {
                    Ok(text) => text,
                    Err(number_format::FormatError::Range) => return Ok(RANGE_ERROR),
                    Err(number_format::FormatError::Number(_)) => return Err(Fault::InvalidState),
                };
                formatted.as_bytes()
            };
            let string = ascii_string(host, budget, heap, text).await?;
            return Ok(BuiltinStep::Return(Value::String(string)));
        }
    };
    Ok(BuiltinStep::Return(Value::Boolean(predicate)))
}

async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let number = if call.args.is_empty() {
        0.0
    } else if let Value::BigInt(id) = call.arg(0) {
        // TODO(anp) round nonzero integers when BigInt storage is accessible.
        if id != BigIntId::new(0) {
            return Err(Fault::Unsupported);
        }
        0.0
    } else {
        let Some(number) = to_number(host, budget, heap, call.arg(0))? else {
            return Ok(TYPE_ERROR);
        };
        number
    };
    let Some(target) = call.new_target else {
        return Ok(BuiltinStep::Return(Value::Number(number)));
    };
    let prototype =
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::NumberPrototype)?;
    heap.reserve(host, budget, 1, 0).await?;
    let object = heap.create_object(host, budget, ObjectKind::Number(number), Some(prototype))?;
    Ok(BuiltinStep::Return(Value::Object(object)))
}

fn this_number_value<H>(heap: &Heap<H>, receiver: Value) -> Result<Option<f64>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Number(number) = receiver {
        return Ok(Some(number));
    }
    if let Value::Object(id) = receiver
        && let ObjectKind::Number(number) = heap.kind(id)?
    {
        return Ok(Some(number));
    }
    Ok(None)
}

fn is_integer(number: f64) -> bool {
    number.is_finite() && number % 1.0 == 0.0
}
