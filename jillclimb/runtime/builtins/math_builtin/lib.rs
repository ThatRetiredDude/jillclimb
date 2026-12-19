//! ECMAScript numeric Math methods with ordered conversion.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::MathMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

/// Only a variadic conversion borrows the invoking frame again.
#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Fixed(Fixed),
    Many(Many),
}

impl Resume {
    pub const fn owner(&self) -> PendingGetter<()> {
        match self {
            Self::Fixed(next) => next.0.owner(),
            Self::Many(next) => next.0.owner(),
        }
    }
}

pub enum Reply<'a> {
    Fixed(Fixed),
    Many(Many, &'a [Value]),
}

#[derive(Clone, Copy, Debug)]
pub struct Fixed(PendingGetter<(Operand, jillclimb_primitive::Resume)>);

#[derive(Clone, Copy, Debug)]
pub struct Many(PendingGetter<(usize, Aggregate, usize, jillclimb_primitive::Resume)>);

#[derive(Clone, Copy, Debug)]
enum Operand {
    First(fn(f64, f64) -> f64, Value),
    Second(fn(f64, f64) -> f64, f64),
    Unary(fn(f64) -> f64),
}

enum Inputs<'a> {
    Fixed(Operand),
    Many(usize, Aggregate, &'a [Value]),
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let unary = |op| Inputs::Fixed(Operand::Unary(op));
    let pair = |op| Inputs::Fixed(Operand::First(op, call.arg(1)));
    let many = |aggregate| Inputs::Many(0, aggregate, call.args);
    let args = match method {
        MathMethod::Abs => unary(f64::abs),
        MathMethod::Acos => unary(jillclimb_math::acos),
        MathMethod::Acosh => unary(jillclimb_math::acosh),
        MathMethod::Asin => unary(jillclimb_math::asin),
        MathMethod::Asinh => unary(jillclimb_math::asinh),
        MathMethod::Atan => unary(jillclimb_math::atan),
        MathMethod::Atanh => unary(jillclimb_math::atanh),
        MathMethod::Cbrt => unary(jillclimb_math::cbrt),
        MathMethod::Ceil => unary(jillclimb_math::ceil),
        MathMethod::Clz32 => unary(|x| f64::from(jillclimb_binary::to_uint32(x).leading_zeros())),
        MathMethod::Cos => unary(jillclimb_math::cos),
        MathMethod::Cosh => unary(jillclimb_math::cosh),
        MathMethod::Exp => unary(jillclimb_math::exp),
        MathMethod::Expm1 => unary(jillclimb_math::expm1),
        MathMethod::F16round => unary(jillclimb_binary::f16round),
        MathMethod::Floor => unary(jillclimb_math::floor),
        MathMethod::Fround => unary(jillclimb_binary::fround),
        MathMethod::Log => unary(jillclimb_math::log),
        MathMethod::Log10 => unary(jillclimb_math::log10),
        MathMethod::Log1p => unary(jillclimb_math::log1p),
        MathMethod::Log2 => unary(jillclimb_math::log2),
        MathMethod::Round => unary(jillclimb_math::round),
        MathMethod::Sign => unary(jillclimb_math::sign),
        MathMethod::Sin => unary(jillclimb_math::sin),
        MathMethod::Sinh => unary(jillclimb_math::sinh),
        MathMethod::Sqrt => unary(jillclimb_math::sqrt),
        MathMethod::Tan => unary(jillclimb_math::tan),
        MathMethod::Tanh => unary(jillclimb_math::tanh),
        MathMethod::Trunc => unary(jillclimb_math::trunc),
        MathMethod::Atan2 => pair(jillclimb_math::atan2),
        MathMethod::Imul => pair(|x, y| {
            f64::from(jillclimb_binary::to_int32(x).wrapping_mul(jillclimb_binary::to_int32(y)))
        }),
        MathMethod::Pow => pair(jillclimb_math::pow),
        MathMethod::Max => many(Aggregate::Maximum(f64::NEG_INFINITY)),
        MathMethod::Min => many(Aggregate::Minimum(f64::INFINITY)),
        MathMethod::Hypot => many(Aggregate::Norm(jillclimb_math::Hypot::default())),
        // Native dispatch selects the entropy provider or exact sum registers.
        MathMethod::Random | MathMethod::SumPrecise => return Err(Fault::Unsupported),
    };
    pin!(advance(host, budget, heap, args, call.arg(0), None)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    reply: Reply<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let (args, conversion) = match reply {
        Reply::Fixed(next) => {
            let (operand, conversion) = next.0.enter(heap)?;
            (Inputs::Fixed(operand), conversion)
        }
        Reply::Many(next, frame) => {
            let (index, aggregate, count, conversion) = next.0.enter(heap)?;
            if frame.len() != count {
                return Err(Fault::InvalidState);
            }
            (Inputs::Many(index, aggregate, frame), conversion)
        }
    };
    let step = pin!(jillclimb_primitive::resume(
        host, budget, heap, conversion, result
    ))
    .await?;
    pin!(advance(
        host,
        budget,
        heap,
        args,
        Value::Undefined,
        Some(step)
    ))
    .await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut args: Inputs<'_>,
    mut current: Value,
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
                Inputs::Fixed(_) => current,
                Inputs::Many(index, aggregate, frame) => {
                    let Some(&arg) = frame.get(index) else {
                        return Ok(number(aggregate.result()));
                    };
                    // Convert even after NaN or infinity fixes the result.
                    budget.charge_fuel(host, 1).await?;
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
            return conversion.try_map_resume(|state| {
                Ok(match args {
                    Inputs::Fixed(operand) => {
                        Resume::Fixed(Fixed(heap.suspend_getter((operand, state))?))
                    }
                    Inputs::Many(index, aggregate, frame) => Resume::Many(Many(
                        heap.suspend_getter((index, aggregate, frame.len(), state))?,
                    )),
                })
            });
        };
        let Some(x) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        };
        match args {
            Inputs::Fixed(Operand::First(method, right)) => {
                current = right;
                args = Inputs::Fixed(Operand::Second(method, x));
            }
            Inputs::Fixed(Operand::Unary(method)) => return Ok(number(method(x))),
            Inputs::Fixed(Operand::Second(method, left)) => {
                return Ok(number(method(left, x)));
            }
            Inputs::Many(index, mut aggregate, frame) => {
                aggregate.add(x);
                args = Inputs::Many(
                    index.checked_add(1).ok_or(Fault::InvalidState)?,
                    aggregate,
                    frame,
                );
            }
        }
    }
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
