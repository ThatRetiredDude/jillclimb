//! ECMAScript Math methods with ordered conversion and explicit host entropy.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost};
use intrinsic::MathMethod;
use policy::{Budget, Capability, Fault, Resource};
use value::Value;

enum Aggregate {
    Maximum(f64),
    Minimum(f64),
    Norm(math::Hypot),
}

impl Aggregate {
    fn fold<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Continue conversion even when NaN or infinity fixes the result.
        for &arg in args {
            budget.charge(host, Resource::Fuel, 1)?;
            let Some(x) = coerce::to_number(host, budget, heap, arg)? else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            match &mut self {
                Self::Maximum(best) => *best = maximum(*best, x),
                Self::Minimum(best) => *best = -maximum(-*best, -x),
                Self::Norm(norm) => norm.add(x),
            }
        }
        let result = match self {
            Self::Maximum(best) | Self::Minimum(best) => best,
            Self::Norm(norm) => norm.result(),
        };
        Ok(number(result))
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    method: MathMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let unary: fn(f64) -> f64 = match method {
        MathMethod::Abs => f64::abs,
        MathMethod::Acos => math::acos,
        MathMethod::Acosh => math::acosh,
        MathMethod::Asin => math::asin,
        MathMethod::Asinh => math::asinh,
        MathMethod::Atan => math::atan,
        MathMethod::Atanh => math::atanh,
        MathMethod::Cbrt => math::cbrt,
        MathMethod::Ceil => math::ceil,
        MathMethod::Clz32 => |x| f64::from(binary::to_uint32(x).leading_zeros()),
        MathMethod::Cos => math::cos,
        MathMethod::Cosh => math::cosh,
        MathMethod::Exp => math::exp,
        MathMethod::Expm1 => math::expm1,
        MathMethod::F16round => binary::f16round,
        MathMethod::Floor => math::floor,
        MathMethod::Fround => binary::fround,
        MathMethod::Log => math::log,
        MathMethod::Log10 => math::log10,
        MathMethod::Log1p => math::log1p,
        MathMethod::Log2 => math::log2,
        MathMethod::Round => math::round,
        MathMethod::Sign => math::sign,
        MathMethod::Sin => math::sin,
        MathMethod::Sinh => math::sinh,
        MathMethod::Sqrt => math::sqrt,
        MathMethod::Tan => math::tan,
        MathMethod::Tanh => math::tanh,
        MathMethod::Trunc => math::trunc,
        MathMethod::Atan2 => return pair(host, budget, heap, call, math::atan2),
        MathMethod::Imul => return pair(host, budget, heap, call, imul),
        MathMethod::Pow => return pair(host, budget, heap, call, math::pow),
        MathMethod::Max => {
            return Aggregate::Maximum(f64::NEG_INFINITY).fold(host, budget, heap, call.args);
        }
        MathMethod::Min => {
            return Aggregate::Minimum(f64::INFINITY).fold(host, budget, heap, call.args);
        }
        MathMethod::Hypot => {
            return Aggregate::Norm(math::Hypot::default()).fold(host, budget, heap, call.args);
        }
        MathMethod::Random => {
            let bits = budget
                .host_call(host, || host.random_bits())
                .await?
                .ok_or(Fault::MissingCapability(Capability::Random))?;
            // The upper 53 bits are an exactly representable nonnegative
            // integer. Scaling by 2^-53 cannot round the result to 1.
            let integer = binary::from_int64((bits >> 11).cast_signed());
            return Ok(number(integer * (f64::EPSILON * 0.5)));
        }
        MathMethod::SumPrecise => {
            if matches!(call.arg(0), Value::Null | Value::Undefined) {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            }
            // TODO(anp) Consume and close the iterator via resumable guest calls.
            return Err(Fault::Unsupported);
        }
    };
    let Some(x) = coerce::to_number(host, budget, heap, call.arg(0))? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    Ok(number(unary(x)))
}

fn pair<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    call: Call<'_>,
    binary: fn(f64, f64) -> f64,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(left) = coerce::to_number(host, budget, heap, call.arg(0))? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let Some(right) = coerce::to_number(host, budget, heap, call.arg(1))? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    Ok(number(binary(left, right)))
}

fn imul(left: f64, right: f64) -> f64 {
    f64::from(binary::to_int32(left).wrapping_mul(binary::to_int32(right)))
}

const fn maximum(left: f64, right: f64) -> f64 {
    if left.is_nan() || left > right || (left.to_bits() == 0 && right == 0.0) {
        left
    } else {
        right
    }
}

const fn number(x: f64) -> BuiltinStep {
    BuiltinStep::Return(Value::Number(if x.is_nan() { f64::NAN } else { x }))
}
