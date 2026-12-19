//! `BigInt` built-ins over instance-local integers and strings.
#![no_std]

use core::pin::pin;

use jillclimb_bigint::BigInt;
use jillclimb_bigint_convert::ParseError;
use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::to_number;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::BigIntMethod;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource, Stop};
use jillclimb_primitive::Hint;
use jillclimb_value::{BigIntId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const RANGE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Range));

/// Guest frames retain only values and conversion state across callbacks.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<PendingIntegers<Conversion>>);

#[derive(Clone, Copy, Debug)]
struct Conversion {
    primitive: jillclimb_primitive::Resume,
    input: Input,
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Constructor,
    Bits { signed: bool, argument: Value },
    Truncate(Width),
    Radix(BigIntId),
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
                let primitive = match step {
                    CallStep::Complete(done) => return Ok(CallStep::Complete(done)),
                    CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
                };
                let conversion = integers.suspend(Conversion {
                    primitive,
                    input: self,
                })?;
                let saved = heap.suspend_getter(conversion)?;
                return Ok(step.map_resume(|_| Resume(saved)));
            };
            let result = match self {
                Self::Constructor => {
                    if let Value::Number(number) = value {
                        let Some(id) = pin!(jillclimb_bigint_ops::from_number(
                            host, budget, integers, number
                        ))
                        .await?
                        else {
                            return Ok(RANGE_ERROR);
                        };
                        Ok(id)
                    } else {
                        pin!(to_bigint(host, budget, heap, integers, value)).await?
                    }
                }
                Self::Bits { signed, argument } => {
                    let Some(number) = to_number(host, budget, heap, value)? else {
                        return Ok(TYPE_ERROR);
                    };
                    let Some(bits) = Length::from_index(number) else {
                        return Ok(RANGE_ERROR);
                    };
                    // ToIndex must finish before ToBigInt touches the second
                    // argument. Even a width of zero requires this conversion.
                    self = Self::Truncate(Width {
                        bits: bits.get(),
                        signed,
                    });
                    step = pin!(jillclimb_primitive::begin(
                        host,
                        budget,
                        heap,
                        argument,
                        Hint::Number
                    ))
                    .await?;
                    continue;
                }
                Self::Truncate(width) => {
                    pin!(convert(host, budget, heap, integers, value, Some(width))).await?
                }
                Self::Radix(id) => {
                    let Some(number) = to_number(host, budget, heap, value)? else {
                        return Ok(TYPE_ERROR);
                    };
                    let radix = to_integer_saturating(number);
                    let Some(radix) = jillclimb_bigint_format::Radix::new(radix) else {
                        return Ok(RANGE_ERROR);
                    };
                    let integer = read(host, budget, integers, id)?;
                    let id = pin!(jillclimb_bigint_format::format(
                        host, budget, heap, integer, radix
                    ))
                    .await?;
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))));
                }
            };
            return Ok(CallStep::Complete(match result {
                Ok(id) => BuiltinStep::Return(Value::BigInt(id)),
                Err(kind) => BuiltinStep::Error(kind),
            }));
        }
    }
}

/// When a width is specified, only the final wrapped integer may enter
/// the store. Boolean and string inputs remain temporary until then.
#[derive(Clone, Copy, Debug)]
struct Width {
    bits: usize,
    signed: bool,
}

// Lookup must use the admitted table. A function pointer cannot capture another one.
type Lookup<H, T> =
    fn(&BigInts<H>, BigIntId) -> Result<Option<T>, Fault<<H as jillclimb_policy::Host>::Error>>;

/// ECMA-262 §21.2. Validate receivers before invoking guest hooks. Only
/// the constructor accepts a Number produced by a conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: BigIntMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let mut first = call.arg(0);
    let input = match method {
        BigIntMethod::Constructor => Input::Constructor,
        BigIntMethod::AsIntN | BigIntMethod::AsUintN => Input::Bits {
            signed: method == BigIntMethod::AsIntN,
            argument: call.arg(1),
        },
        BigIntMethod::ValueOf | BigIntMethod::ToString | BigIntMethod::ToLocaleString => {
            let Some(id) = receiver(heap, call.receiver)? else {
                return Ok(TYPE_ERROR);
            };
            if method == BigIntMethod::ValueOf {
                let id = integers.existing(host, budget, id)?.commit(|| {})?;
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::BigInt(id))));
            }
            let integer = read(host, budget, integers, id)?;
            if method == BigIntMethod::ToLocaleString {
                // The VM routes locale methods through numeric_call.
                // Direct callers can request the English default here.
                if !matches!(first, Value::Undefined) || !matches!(call.arg(1), Value::Undefined) {
                    return Err(Fault::Unsupported);
                }
                let id = pin!(jillclimb_bigint_format::english(
                    host, budget, heap, integer
                ))
                .await?;
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))));
            }
            // An object that converts to undefined yields radix 0. Only
            // an argument that is already undefined defaults to decimal.
            if matches!(first, Value::Undefined) {
                first = Value::Number(10.0);
            }
            Input::Radix(id)
        }
    };
    let step = pin!(jillclimb_primitive::begin(
        host,
        budget,
        heap,
        first,
        Hint::Number
    ))
    .await?;
    pin!(input.advance(host, budget, heap, integers, step)).await
}

/// Resume an argument conversion with a guest return or throw. Terminal
/// faults stay outside the JavaScript completion protocol.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let resume = resume.0.enter(heap)?.enter(integers)?;
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    let step = pin!(jillclimb_primitive::resume(
        host,
        budget,
        heap,
        resume.primitive,
        result
    ))
    .await?;
    pin!(resume.input.advance(host, budget, heap, integers, step)).await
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
    fixed(
        host,
        budget,
        heap,
        integers,
        primitive,
        |integers, id| Ok(Some(integers.bits64(id)?)),
        |units, budget| {
            let n = jillclimb_bigint_convert::parse_u64(units, &mut || {
                budget.spend(host, Resource::Fuel, 1)
            })?;
            Ok(Some(n))
        },
    )
}

/// Exact primitive `ToBigInt` for APIs whose entire valid domain fits
/// in i128. Callers check their domain after conversion and must
/// complete any object conversion with number hint first.
pub fn to_i128<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    primitive: Value,
) -> Result<Result<i128, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    fixed(
        host,
        budget,
        heap,
        integers,
        primitive,
        |integers, id| Ok(integers.get(id)?.as_i128()),
        |units, budget| {
            jillclimb_bigint_convert::parse_i128(units, &mut || {
                budget.spend(host, Resource::Fuel, 1)
            })
        },
    )
}

fn fixed<H, T>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    primitive: Value,
    integer: Lookup<H, T>,
    text: impl FnOnce(&[u16], &mut Budget) -> Result<Option<T>, ParseError<Stop>>,
) -> Result<Result<T, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
    T: From<bool>,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    if let Err(stop) = budget.spend(host, Resource::Fuel, 1) {
        return Err(stop.fault());
    }
    // Return the lookup results directly. Carrying a host-sized fault
    // through the digit scanner would multiply its stack cost.
    let bounded = |n: Option<T>| n.ok_or(ErrorKind::Range);
    match primitive {
        Value::Undefined | Value::Null | Value::Number(_) | Value::Symbol(_) => {
            Ok(Err(ErrorKind::Type))
        }
        Value::Boolean(value) => Ok(Ok(T::from(value))),
        Value::BigInt(id) => {
            let n = integer(integers, id);
            budget.check(host)?;
            n.map(bounded)
        }
        Value::String(id) => match heap.string(id) {
            Err(cause) => Err(cause),
            Ok(units) => match text(units, budget) {
                Ok(n) => Ok(bounded(n)),
                Err(ParseError::InvalidSyntax) => Ok(Err(ErrorKind::Syntax)),
                Err(ParseError::Interrupted(cause)) => Err(cause.fault()),
            },
        },
        Value::Object(_) => Err(Fault::Unsupported),
    }
}

/// The primitive part of `ToBigInt` for integer widths and typed storage.
/// Only the explicit `BigInt` function accepts a Number.
pub fn to_bigint<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &mut BigInts<H>,
    primitive: Value,
) -> impl Future<Output = Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>>
where
    H: HeapHost + BigIntHost,
{
    convert(host, budget, heap, integers, primitive, None)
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
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    let integer = match primitive {
        Value::Undefined | Value::Null | Value::Number(_) | Value::Symbol(_) => {
            return Ok(Err(ErrorKind::Type));
        }
        Value::Boolean(true) => BigInt::ONE,
        Value::Boolean(false) => BigInt::ZERO,
        Value::BigInt(id) => {
            if let Some(Width { bits, signed }) = width {
                return pin!(jillclimb_bigint_ops::truncate(
                    host, budget, integers, id, bits, signed
                ))
                .await;
            }
            return integers.existing(host, budget, id)?.commit(|| {}).map(Ok);
        }
        Value::String(id) => {
            let units = heap.string(id)?;
            if let Some(Width { bits, signed }) = width {
                return pin!(jillclimb_bigint_ops::truncate_string(
                    host, budget, integers, units, bits, signed
                ))
                .await;
            }
            let parsed = pin!(jillclimb_bigint_ops::from_string(
                host, budget, integers, units
            ))
            .await?;
            return Ok(parsed.ok_or(ErrorKind::Syntax));
        }
        // Callers must complete ToPrimitive before entering this operation.
        Value::Object(_) => return Err(Fault::Unsupported),
    };
    if let Some(Width { bits, signed }) = width {
        return pin!(jillclimb_bigint_ops::truncate_value(
            host, budget, integers, integer, bits, signed
        ))
        .await;
    }
    Ok(Ok(pin!(integers.intern(host, budget, integer)).await?))
}

/// `ThisBigIntValue` inspects only the internal slot, without calling
/// conversion methods or following the receiver's prototype chain.
/// Extract a primitive or boxed integer before locale option getters run.
pub fn receiver<H>(heap: &Heap<H>, value: Value) -> Result<Option<BigIntId>, Fault<H::Error>>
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

/// A rejected view can cancel its payer just as a successful loan can.
fn read<'a, H>(
    host: &H,
    budget: &mut Budget,
    integers: &'a BigInts<H>,
    id: BigIntId,
) -> Result<BigInt<'a>, Fault<H::Error>>
where
    H: BigIntHost,
{
    let result = integers.get(id);
    budget.check(host)?;
    result
}
