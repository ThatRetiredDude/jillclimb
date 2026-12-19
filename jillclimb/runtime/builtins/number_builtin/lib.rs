//! Number constructor, predicates, text conversion and prototype methods.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, ascii_string, to_number};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, NumberMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_value::{BigIntId, ObjectId, Value};

const TYPE_ERROR: Outcome = Outcome::Step(BuiltinStep::Error(ErrorKind::Type));
const RANGE_ERROR: Outcome = Outcome::Step(BuiltinStep::Error(ErrorKind::Range));
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Captured state for a guest conversion or prototype getter.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Convert(PendingIntegers<(jillclimb_primitive::Resume, Input)>),
    Prototype(f64, jillclimb_constructor_prototype::Lookup),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Constructor(Option<ObjectId>),
    Numeric(NumberMethod, Value),
    Text(Option<Value>),
    Radix(Value),
}

impl Input {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                let state = match step {
                    CallStep::Complete(result) => return Ok(CallStep::Complete(result)),
                    CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
                };
                let saved = integers.suspend((state, self))?;
                let pending = heap.suspend_getter(Next::Convert(saved))?;
                return Ok(step.map_resume(|_| Resume(pending)));
            };
            let mut args = [value, Value::Undefined];
            let mut receiver = Value::Undefined;
            let mut new_target = None;
            let method = match self {
                Self::Constructor(target) => {
                    if let Value::BigInt(id) = value {
                        args[0] = Value::Number(jillclimb_bigint_ops::to_number(
                            host, budget, integers, id,
                        )?);
                    }
                    new_target = target;
                    NumberMethod::Constructor
                }
                Self::Numeric(method, this) => {
                    // An object returning undefined supplies NaN to
                    // ToIntegerOrInfinity. It does not omit the argument.
                    if matches!(value, Value::Undefined) {
                        args[0] = Value::Number(f64::NAN);
                    }
                    receiver = this;
                    method
                }
                Self::Text(radix) => {
                    // ToString can throw before any radix conversion. Keep
                    // the primitive, whose spelling cannot change during a
                    // callback, so temporary digits need no guest identity.
                    if matches!(value, Value::Symbol(_)) {
                        return Ok(TYPE);
                    }
                    if let Some(radix) = radix {
                        self = Self::Radix(value);
                        step = pin!(jillclimb_primitive::begin(
                            host,
                            budget,
                            heap,
                            radix,
                            Hint::Number
                        ))
                        .await?;
                        continue;
                    }
                    if let Value::BigInt(id) = value {
                        let number = jillclimb_bigint_ops::to_number(host, budget, integers, id)?;
                        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
                            number,
                        ))));
                    }
                    NumberMethod::ParseFloat
                }
                Self::Radix(text) => {
                    if let Value::BigInt(id) = text {
                        let Some(radix) = to_number(host, budget, heap, value)? else {
                            return Ok(TYPE);
                        };
                        let number = pin!(parse_integer(
                            host,
                            budget,
                            integers,
                            id,
                            jillclimb_binary::to_int32(radix)
                        ))
                        .await?;
                        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
                            number,
                        ))));
                    }
                    args = [text, value];
                    NumberMethod::ParseInt
                }
            };
            let call = Call {
                receiver,
                new_target,
                args: &args,
            };
            return pin!(complete(host, budget, heap, method, call)).await;
        }
    }
}

/// All primitive coercions and checks finish before storage is requested.
enum Outcome {
    Step(BuiltinStep),
    Construct(f64, ObjectId),
    Localized(f64),
    Text(usize),
}

/// Apply the method's coercions in order, suspending on observable
/// property access and guest methods with a metered continuation.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: NumberMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() && method != NumberMethod::Constructor {
        return Ok(TYPE);
    }
    let first = call.arg(0);
    let input = match method {
        NumberMethod::Constructor if !call.args.is_empty() => Input::Constructor(call.new_target),
        NumberMethod::ParseFloat => Input::Text(None),
        NumberMethod::ParseInt => Input::Text(Some(call.arg(1))),
        NumberMethod::GlobalIsFinite | NumberMethod::GlobalIsNaN => {
            Input::Numeric(method, Value::Undefined)
        }
        NumberMethod::ToString
        | NumberMethod::ToFixed
        | NumberMethod::ToExponential
        | NumberMethod::ToPrecision
            if matches!(first, Value::Object(_)) =>
        {
            let Some(number) = this_number_value(heap, call.receiver)? else {
                return Ok(TYPE);
            };
            Input::Numeric(method, Value::Number(number))
        }
        NumberMethod::Constructor
        | NumberMethod::IsFinite
        | NumberMethod::IsInteger
        | NumberMethod::IsNaN
        | NumberMethod::IsSafeInteger
        | NumberMethod::ValueOf
        | NumberMethod::ToLocaleString
        | NumberMethod::ToString
        | NumberMethod::ToFixed
        | NumberMethod::ToExponential
        | NumberMethod::ToPrecision => {
            return pin!(complete(host, budget, heap, method, call)).await;
        }
    };
    let hint = if matches!(input, Input::Text(_)) {
        Hint::String
    } else {
        Hint::Number
    };
    let step = pin!(jillclimb_primitive::begin(host, budget, heap, first, hint)).await?;
    pin!(input.advance(host, budget, heap, integers, step)).await
}

/// Only guest returns and throws can resume a suspended conversion.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let next = state.0.enter(heap)?;
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    match next {
        Next::Convert(saved) => {
            let (state, input) = saved.enter(integers)?;
            budget.charge_fuel(host, 1).await?;
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, state, result
            ))
            .await?;
            pin!(input.advance(host, budget, heap, integers, step)).await
        }
        Next::Prototype(number, lookup) => {
            budget.charge_fuel(host, 1).await?;
            let value = match result {
                Ok(value) => value,
                Err(reason) => return Ok(CallStep::Complete(BuiltinStep::Throw(reason))),
            };
            let Some(prototype) = lookup.finish(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            pin!(wrap(host, budget, heap, number, prototype)).await
        }
    }
}

/// Direct dispatch for callers without an integer store or guest frames.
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
    heap.check_payer(budget)?;
    let step = pin!(complete(host, budget, heap, method, call)).await?;
    let CallStep::Complete(result) = step else {
        return Err(Fault::Unsupported);
    };
    Ok(result)
}

async fn complete<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: NumberMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut bytes = [0; jillclimb_number::MAX_RADIX_LEN];
    let outcome = prepare(host, budget, heap, method, call, &mut bytes)?;
    let text = match outcome {
        Outcome::Step(step) => return Ok(CallStep::Complete(step)),
        Outcome::Construct(number, target) => {
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::NumberPrototype,
            ))
            .await?;
            return match step {
                Step::Ready(proto) => pin!(wrap(host, budget, heap, number, proto)).await,
                Step::Invoke(step) => step.try_map_resume(|lookup| {
                    heap.suspend_getter(Next::Prototype(number, lookup))
                        .map(Resume)
                }),
            };
        }
        Outcome::Localized(number) => {
            let step = pin!(jillclimb_number_format_builtin::locale_string(
                host,
                budget,
                heap,
                number,
                call.arg(0),
                call.arg(1),
            ))
            .await?;
            return Ok(CallStep::Complete(step));
        }
        Outcome::Text(length) => bytes.get(..length).ok_or(Fault::InvalidState)?,
    };
    let string = pin!(ascii_string(host, budget, heap, text)).await?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::String(
        string,
    ))))
}

fn prepare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    method: NumberMethod,
    call: Call<'_>,
    bytes: &mut [u8; jillclimb_number::MAX_RADIX_LEN],
) -> Result<Outcome, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != NumberMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    let first = call.arg(0);
    let predicate = match method {
        NumberMethod::Constructor => return constructor(host, budget, heap, call),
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
                jillclimb_number_parse::parse_int(units, jillclimb_binary::to_int32(radix), || {
                    budget.charge(host, Resource::Fuel, 1)
                })?
            } else {
                jillclimb_number_parse::parse_float(units, || {
                    budget.charge(host, Resource::Fuel, 1)
                })?
            };
            return Ok(Outcome::Step(BuiltinStep::Return(Value::Number(number))));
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
                return Ok(Outcome::Step(BuiltinStep::Return(Value::Number(number))));
            }
            if method == NumberMethod::ToLocaleString {
                return Ok(Outcome::Localized(number));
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
            if method == NumberMethod::ToString {
                let base = jillclimb_binary::to_integer_saturating(count.unwrap_or(10.0));
                let Some(radix) = jillclimb_number::Radix::new(base) else {
                    return Ok(RANGE_ERROR);
                };
                let text = jillclimb_number::radix(number, radix, bytes)
                    .map_err(|_| Fault::InvalidState)?;
                return Ok(Outcome::Text(text.len()));
            }
            let result = if method == NumberMethod::ToFixed {
                jillclimb_number_format::fixed(number, count)
            } else if method == NumberMethod::ToExponential {
                jillclimb_number_format::exponential(number, count)
            } else {
                jillclimb_number_format::precision(number, count)
            };
            return match result {
                Ok(text) => {
                    let spelling = text.as_bytes();
                    bytes
                        .get_mut(..spelling.len())
                        .ok_or(Fault::InvalidState)?
                        .copy_from_slice(spelling);
                    Ok(Outcome::Text(spelling.len()))
                }
                Err(jillclimb_number_format::FormatError::Range) => Ok(RANGE_ERROR),
                Err(jillclimb_number_format::FormatError::Number(_)) => Err(Fault::InvalidState),
            };
        }
    };
    Ok(Outcome::Step(BuiltinStep::Return(Value::Boolean(
        predicate,
    ))))
}

fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    call: Call<'_>,
) -> Result<Outcome, Fault<H::Error>>
where
    H: HeapHost,
{
    let number = if call.args.is_empty() {
        0.0
    } else if let Value::BigInt(id) = call.arg(0) {
        // The resumable entry rounds every nonzero integer before this step.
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
        return Ok(Outcome::Step(BuiltinStep::Return(Value::Number(number))));
    };
    Ok(Outcome::Construct(number, target))
}

async fn wrap<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    number: f64,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Number(number), Some(prototype))?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))
}

/// The decimal spelling of a canonical integer is a complete numeral
/// with no leading zeroes or exponent. Other radices may consume a prefix.
async fn parse_integer<H>(
    host: &H,
    budget: &mut Budget,
    integers: &BigInts<H>,
    id: BigIntId,
    radix: i32,
) -> Result<f64, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let integer = integers.get(id)?;
    if matches!(radix, 0 | 10) {
        return jillclimb_bigint_ops::to_number(host, budget, integers, id);
    }
    let Some(radix) = jillclimb_number::Radix::new(i64::from(radix)) else {
        return Ok(f64::NAN);
    };
    pin!(jillclimb_bigint_format::with_decimal(
        host,
        budget,
        integer,
        |meter, units| {
            jillclimb_number_parse::parse_int_prefix(units, Some(radix), || {
                meter.charge(host, Resource::Fuel, 1)
            })
        }
    ))
    .await
}

/// Read the primitive or its wrapper's slot without invoking guest code.
pub fn this_number_value<H>(heap: &Heap<H>, receiver: Value) -> Result<Option<f64>, Fault<H::Error>>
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
