//! Evaluate operator operands in specification order using explicit guest
//! continuations for observable coercions. Pin nested futures in place
//! to avoid large copies in native poll frames.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_ops::Operand;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only the operand that remains live across a callback is stored.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Continuation);

#[derive(Clone, Copy, Debug)]
enum Continuation {
    Instance(jillclimb_instanceof::Resume),
    Has,
    Convert(Target, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Target {
    String,
    In(ObjectId),
    Unary(UnaryOp),
    Left(BinaryOp, Value),
    Right(BinaryOp, Value),
}

impl Target {
    const fn hint(self) -> Option<Hint> {
        match self {
            Self::Unary(UnaryOp::Typeof | UnaryOp::Not | UnaryOp::Void) => None,
            Self::String | Self::In(_) => Some(Hint::String),
            Self::Left(BinaryOp::Add | BinaryOp::Equal | BinaryOp::NotEqual, _)
            | Self::Right(BinaryOp::Add | BinaryOp::Equal | BinaryOp::NotEqual, _) => {
                Some(Hint::Default)
            }
            Self::Unary(_) | Self::Left(..) | Self::Right(..) => Some(Hint::Number),
        }
    }

    fn suspend(self, step: CallStep<jillclimb_primitive::Resume>) -> CallStep<Resume> {
        step.map_resume(|resume| Resume(Continuation::Convert(self, resume)))
    }
}

/// Evaluate `ToString` for one template substitution. Complete all
/// observable coercions before the next substitution is evaluated.
pub async fn begin_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    pin!(advance(host, budget, heap, integers, Target::String, value)).await
}

pub async fn begin_unary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    op: UnaryOp,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let target = Target::Unary(op);
    pin!(advance(host, budget, heap, integers, target, value)).await
}

pub async fn begin_binary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    op: BinaryOp,
    left: Value,
    right: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.check(host)?;
    if let Some(result) = jillclimb_expressions::direct_equality(heap, op, left, right)? {
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
            result,
        ))));
    }
    if op == BinaryOp::InstanceOf {
        let step = pin!(jillclimb_instanceof::operator(
            host, budget, heap, left, right
        ))
        .await?;
        return Ok(step.map_resume(|resume| Resume(Continuation::Instance(resume))));
    }
    let target = if op == BinaryOp::In {
        let Value::Object(object) = right else {
            return Ok(CallStep::Complete(TYPE_ERROR));
        };
        Target::In(object)
    } else {
        Target::Left(op, right)
    };
    pin!(advance(host, budget, heap, integers, target, left)).await
}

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
    match resume.0 {
        Continuation::Instance(resume) => {
            let step = pin!(jillclimb_instanceof::resume(
                host, budget, heap, resume, result
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Continuation::Instance(next))))
        }
        Continuation::Has => {
            budget.charge_fuel(host, 1).await?;
            let result = match result {
                Ok(value @ Value::Boolean(_)) => BuiltinStep::Return(value),
                Ok(_) => return Err(Fault::InvalidState),
                Err(error) => {
                    heap.check_value(error)?;
                    BuiltinStep::Throw(error)
                }
            };
            Ok(CallStep::Complete(result))
        }
        Continuation::Convert(target, resume) => {
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, resume, result
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(target.suspend(step));
            };
            pin!(advance(host, budget, heap, integers, target, value)).await
        }
    }
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    mut target: Target,
    mut value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    loop {
        budget.check(host)?;
        if matches!(value, Value::Object(_))
            && let Some(hint) = target.hint()
        {
            let step = pin!(jillclimb_primitive::begin(host, budget, heap, value, hint)).await?;
            let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                return Ok(target.suspend(step));
            };
            value = primitive;
        }
        let result = match target {
            Target::String => {
                let id = if let Value::BigInt(id) = value {
                    let integer = integers.get(id)?;
                    pin!(jillclimb_bigint_format::format(
                        host, budget, heap, integer, 10
                    ))
                    .await?
                } else if let Some(id) =
                    pin!(jillclimb_coerce::to_string(host, budget, heap, value)).await?
                {
                    id
                } else {
                    return Ok(CallStep::Complete(TYPE_ERROR));
                };
                BuiltinStep::Return(Value::String(id))
            }
            Target::Unary(op) => {
                if let Value::BigInt(id) = value
                    && op != UnaryOp::Typeof
                {
                    pin!(jillclimb_bigint_ops::unary(host, budget, integers, op, id)).await?
                } else {
                    pin!(jillclimb_expressions::unary(host, budget, heap, op, value)).await?
                }
            }
            Target::In(object) => {
                let step = pin!(membership(host, budget, heap, integers, object, value)).await?;
                return Ok(step.map_resume(|()| Resume(Continuation::Has)));
            }
            Target::Left(op, right) => {
                // Numeric operators convert the left operand completely before
                // invoking any right-hand hook. Addition and ordering convert
                // both operands to primitives before choosing the result type.
                if !matches!(op, BinaryOp::Add | BinaryOp::Equal | BinaryOp::NotEqual)
                    && !jillclimb_operators::relational(op)
                    && !matches!(value, Value::BigInt(_))
                {
                    let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)?
                    else {
                        return Ok(CallStep::Complete(TYPE_ERROR));
                    };
                    value = Value::Number(number);
                }
                target = Target::Right(op, value);
                value = right;
                continue;
            }
            Target::Right(op, left) => {
                pin!(apply(host, budget, heap, integers, op, left, value)).await?
            }
        };
        return Ok(CallStep::Complete(result));
    }
}

async fn membership<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    object: ObjectId,
    value: Value,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge_fuel(host, 1).await?;
    if let Some(key) = PropertyKey::from_value(value) {
        return jillclimb_proxy_trap::has_key(host, budget, heap, object, key);
    }
    if let Value::BigInt(id) = value
        && id != BigIntId::new(0)
    {
        let n = integers.get(id)?;
        let size = jillclimb_bigint_format::capacity(n, 10)?;
        pin!(heap.reserve(host, budget, 1, size)).await?;
        let mut scratch = heap.batch();
        let id = pin!(jillclimb_bigint_format::format_in(
            host,
            budget,
            &mut scratch,
            n,
            10
        ))
        .await?;
        return jillclimb_proxy_trap::has_staged(host, budget, scratch, object, id);
    }
    if matches!(value, Value::Object(_)) {
        return Err(Fault::InvalidState);
    }
    let text = jillclimb_coerce::Text::new(value)?.ok_or(Fault::InvalidState)?;
    let units = text.inline().ok_or(Fault::InvalidState)?;
    pin!(jillclimb_proxy_trap::has_named(
        host, budget, heap, object, units
    ))
    .await
}

async fn apply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    op: BinaryOp,
    left: Value,
    right: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (id, other, integer_first) = if let Value::BigInt(id) = left {
        (id, right, true)
    } else if let Value::BigInt(id) = right {
        (id, left, false)
    } else {
        return pin!(jillclimb_expressions::binary(
            host, budget, heap, op, left, right
        ))
        .await;
    };
    if op == BinaryOp::Add
        && let Value::String(text) = other
    {
        let n = integers.get(id)?;
        let result = pin!(jillclimb_bigint_format::concatenate(
            host,
            budget,
            heap,
            n,
            text,
            integer_first
        ))
        .await?;
        return Ok(BuiltinStep::Return(Value::String(result)));
    }
    let loose = matches!(op, BinaryOp::Equal | BinaryOp::NotEqual);
    if loose || jillclimb_operators::relational(op) {
        if loose && matches!(other, Value::Symbol(_) | Value::Null | Value::Undefined) {
            return Ok(BuiltinStep::Return(Value::Boolean(
                op == BinaryOp::NotEqual,
            )));
        }
        let rhs = match other {
            Value::BigInt(id) => Operand::BigInt(id),
            Value::String(id) => Operand::String(heap.string(id)?),
            Value::Number(_) | Value::Boolean(_) | Value::Undefined | Value::Null => {
                let number = jillclimb_coerce::to_number(host, budget, heap, other)?
                    .ok_or(Fault::InvalidState)?;
                Operand::Number(number)
            }
            Value::Symbol(_) => return Ok(TYPE_ERROR),
            Value::Object(_) => return Err(Fault::InvalidState),
        };
        let mut order = pin!(jillclimb_bigint_ops::compare(
            host, budget, integers, id, rhs
        ))
        .await?;
        if !integer_first {
            order = order.map(Ordering::reverse);
        }
        return Ok(BuiltinStep::Return(Value::Boolean(
            jillclimb_operators::comparison(op, order),
        )));
    }
    let Value::BigInt(rhs) = other else {
        // Both ToNumeric operations precede the type check. A string on
        // the right still needs a metered scan. A Symbol fails conversion
        // before either numeric type can be compared.
        let Some(number) = jillclimb_coerce::to_number(host, budget, heap, other)? else {
            return Ok(TYPE_ERROR);
        };
        let reason = if number.is_nan() {
            "cannot mix BigInt with NaN"
        } else if number.is_infinite() {
            "cannot mix BigInt with infinity"
        } else {
            "cannot mix BigInt and Number"
        };
        let error = pin!(Diagnostic::Type(reason).create(host, budget, heap)).await?;
        return Ok(BuiltinStep::Throw(Value::Object(error)));
    };
    if op == BinaryOp::Exponentiate && integers.get(rhs)?.negative() {
        let error = pin!(
            Diagnostic::Range("BigInt exponent cannot be negative").create(host, budget, heap)
        )
        .await?;
        return Ok(BuiltinStep::Throw(Value::Object(error)));
    }
    pin!(jillclimb_bigint_ops::binary(
        host, budget, integers, op, id, rhs
    ))
    .await
}
