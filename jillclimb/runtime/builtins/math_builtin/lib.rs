//! ECMAScript Math methods with ordered conversion and explicit host entropy.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::MathMethod;
use jillclimb_policy::{Budget, Capability, Fault, Resource};
use jillclimb_value::Value;

/// A pending numeric conversion and the preceding arguments' results.
/// The invoking frame retains its argument list across guest callbacks.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    args: Inputs,
    conversion: jillclimb_primitive::Resume,
}

#[derive(Clone, Copy, Debug)]
enum Inputs {
    First(MathMethod),
    Second(MathMethod, f64),
    Many(usize, Aggregate),
}

#[derive(Clone, Copy, Debug)]
enum Aggregate {
    Maximum(f64),
    Minimum(f64),
    Norm(jillclimb_math::Hypot),
}

impl Aggregate {
    fn add(&mut self, x: f64) {
        match self {
            Self::Maximum(best) => *best = maximum(*best, x),
            Self::Minimum(best) => *best = -maximum(-*best, -x),
            Self::Norm(norm) => norm.add(x),
        }
    }

    fn result(self) -> f64 {
        match self {
            Self::Maximum(best) | Self::Minimum(best) => best,
            Self::Norm(norm) => norm.result(),
        }
    }
}

/// Direct dispatch for callers without guest callback frames.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: MathMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(result) = begin(host, budget, heap, method, call).await? else {
        return Err(Fault::Unsupported);
    };
    Ok(result)
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: MathMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    if method == MathMethod::Random {
        let bits = pin!(budget.host_call(host, || host.random_bits()))
            .await?
            .ok_or(Fault::MissingCapability(Capability::Random))?;
        // Scaling the upper 53 bits by 2^-53 cannot round the result to 1.
        let integer = jillclimb_binary::from_int64((bits >> 11).cast_signed());
        return Ok(number(integer * (f64::EPSILON * 0.5)));
    }
    if method == MathMethod::SumPrecise {
        // The VM dispatches sumPrecise through builtin_work so the
        // invocation can reserve metered registers for its exact sum.
        return Err(Fault::Unsupported);
    }
    let args = if method == MathMethod::Max {
        Inputs::Many(0, Aggregate::Maximum(f64::NEG_INFINITY))
    } else if method == MathMethod::Min {
        Inputs::Many(0, Aggregate::Minimum(f64::INFINITY))
    } else if method == MathMethod::Hypot {
        Inputs::Many(0, Aggregate::Norm(jillclimb_math::Hypot::default()))
    } else {
        Inputs::First(method)
    };
    pin!(advance(host, budget, heap, args, call, None)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_primitive::resume(
        host,
        budget,
        heap,
        resume.conversion,
        result
    ))
    .await?;
    pin!(advance(host, budget, heap, resume.args, call, Some(step))).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut args: Inputs,
    call: Call<'_>,
    mut step: Option<CallStep<jillclimb_primitive::Resume>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        let conversion = if let Some(step) = step.take() {
            step
        } else {
            let value = match args {
                Inputs::First(_) => call.arg(0),
                Inputs::Second(..) => call.arg(1),
                Inputs::Many(index, aggregate) => {
                    let Some(&arg) = call.args.get(index) else {
                        return Ok(number(aggregate.result()));
                    };
                    // Convert even after NaN or infinity fixes the result.
                    budget.charge(host, Resource::Fuel, 1)?;
                    arg
                }
            };
            pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                value,
                jillclimb_primitive::Hint::Number
            ))
            .await?
        };
        let CallStep::Complete(BuiltinStep::Return(value)) = conversion else {
            return Ok(conversion.map_resume(|conversion| Resume { args, conversion }));
        };
        let Some(x) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        };
        match args {
            Inputs::First(method @ (MathMethod::Atan2 | MathMethod::Imul | MathMethod::Pow)) => {
                args = Inputs::Second(method, x);
            }
            Inputs::First(method) => return Ok(number(scalar(method, x, 0.0)?)),
            Inputs::Second(method, left) => return Ok(number(scalar(method, left, x)?)),
            Inputs::Many(index, mut aggregate) => {
                aggregate.add(x);
                args = Inputs::Many(index.checked_add(1).ok_or(Fault::InvalidState)?, aggregate);
            }
        }
    }
}

fn scalar<E>(method: MathMethod, x: f64, y: f64) -> Result<f64, Fault<E>> {
    Ok(match method {
        MathMethod::Abs => f64::abs(x),
        MathMethod::Acos => jillclimb_math::acos(x),
        MathMethod::Acosh => jillclimb_math::acosh(x),
        MathMethod::Asin => jillclimb_math::asin(x),
        MathMethod::Asinh => jillclimb_math::asinh(x),
        MathMethod::Atan => jillclimb_math::atan(x),
        MathMethod::Atanh => jillclimb_math::atanh(x),
        MathMethod::Cbrt => jillclimb_math::cbrt(x),
        MathMethod::Ceil => jillclimb_math::ceil(x),
        MathMethod::Clz32 => f64::from(jillclimb_binary::to_uint32(x).leading_zeros()),
        MathMethod::Cos => jillclimb_math::cos(x),
        MathMethod::Cosh => jillclimb_math::cosh(x),
        MathMethod::Exp => jillclimb_math::exp(x),
        MathMethod::Expm1 => jillclimb_math::expm1(x),
        MathMethod::F16round => jillclimb_binary::f16round(x),
        MathMethod::Floor => jillclimb_math::floor(x),
        MathMethod::Fround => jillclimb_binary::fround(x),
        MathMethod::Log => jillclimb_math::log(x),
        MathMethod::Log10 => jillclimb_math::log10(x),
        MathMethod::Log1p => jillclimb_math::log1p(x),
        MathMethod::Log2 => jillclimb_math::log2(x),
        MathMethod::Round => jillclimb_math::round(x),
        MathMethod::Sign => jillclimb_math::sign(x),
        MathMethod::Sin => jillclimb_math::sin(x),
        MathMethod::Sinh => jillclimb_math::sinh(x),
        MathMethod::Sqrt => jillclimb_math::sqrt(x),
        MathMethod::Tan => jillclimb_math::tan(x),
        MathMethod::Tanh => jillclimb_math::tanh(x),
        MathMethod::Trunc => jillclimb_math::trunc(x),
        MathMethod::Atan2 => jillclimb_math::atan2(x, y),
        MathMethod::Imul => {
            f64::from(jillclimb_binary::to_int32(x).wrapping_mul(jillclimb_binary::to_int32(y)))
        }
        MathMethod::Pow => jillclimb_math::pow(x, y),
        MathMethod::Max
        | MathMethod::Min
        | MathMethod::Hypot
        | MathMethod::Random
        | MathMethod::SumPrecise => return Err(Fault::InvalidState),
    })
}

const fn maximum(left: f64, right: f64) -> f64 {
    if left.is_nan() || left > right || (left.to_bits() == 0 && right == 0.0) {
        left
    } else {
        right
    }
}

const fn number(x: f64) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(Value::Number(if x.is_nan() {
        f64::NAN
    } else {
        x
    })))
}
