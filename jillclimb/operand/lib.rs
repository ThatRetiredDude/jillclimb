//! Evaluate operator operands in specification order using explicit guest
//! continuations for observable coercions. Pin nested futures in place
//! to avoid large copies in native poll frames.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use bigint_ops::Operand;
use bigint_store::{BigIntHost, BigInts};
use bytecode::{BinaryOp, UnaryOp};
use call::{BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault};
use primitive::Hint;
use value::{BigIntId, ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only the operand that remains live across a callback is stored.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Continuation);

#[derive(Clone, Copy, Debug)]
enum Continuation {
    Instance(instanceof::Resume),
    Convert(Target, primitive::Resume),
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

    fn suspend(self, step: CallStep<primitive::Resume>) -> CallStep<Resume> {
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
    if let Some(result) = expressions::direct_equality(heap, op, left, right)? {
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
            result,
        ))));
    }
    if op == BinaryOp::InstanceOf {
        let step = instanceof::operator(host, budget, heap, left, right)?;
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
            let step = instanceof::resume(host, budget, heap, resume, result)?;
            Ok(step.map_resume(|next| Resume(Continuation::Instance(next))))
        }
        Continuation::Convert(target, resume) => {
            let step = pin!(primitive::resume(host, budget, heap, resume, result)).await?;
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
            let step = pin!(primitive::begin(host, budget, heap, value, hint)).await?;
            let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                return Ok(target.suspend(step));
            };
            value = primitive;
        }
        let result = match target {
            Target::String => {
                let id = if let Value::BigInt(id) = value {
                    let integer = integers.get(id)?;
                    pin!(bigint_format::format(host, budget, heap, integer, 10)).await?
                } else if let Some(id) = pin!(coerce::to_string(host, budget, heap, value)).await? {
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
                    pin!(bigint_ops::unary(host, budget, integers, op, id)).await?
                } else {
                    pin!(expressions::unary(host, budget, heap, op, value)).await?
                }
            }
            Target::In(object) => {
                if let Value::BigInt(id) = value
                    && id != BigIntId::new(0)
                {
                    // Arbitrary integer names require scratch space. The
                    // result never retains the key, even on a successful lookup.
                    let n = integers.get(id)?;
                    let size = bigint_format::capacity(n, 10)?;
                    pin!(heap.reserve(host, budget, 1, size)).await?;
                    let mut scratch = heap.batch();
                    let id = bigint_format::format_in(host, budget, &mut scratch, n, 10)?;
                    expressions::has_property(host, budget, &scratch, object, Value::String(id))?
                } else {
                    expressions::has_property(host, budget, heap, object, value)?
                }
            }
            Target::Left(op, right) => {
                // Numeric operators convert the left operand completely before
                // invoking any right-hand hook. Addition and ordering convert
                // both operands to primitives before choosing the result type.
                if !matches!(op, BinaryOp::Add | BinaryOp::Equal | BinaryOp::NotEqual)
                    && !operators::relational(op)
                    && !matches!(value, Value::BigInt(_))
                {
                    let Some(number) = coerce::to_number(host, budget, heap, value)? else {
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
        return pin!(expressions::binary(host, budget, heap, op, left, right)).await;
    };
    if op == BinaryOp::Add
        && let Value::String(text) = other
    {
        let n = integers.get(id)?;
        let result = pin!(bigint_format::concatenate(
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
    if loose || operators::relational(op) {
        if loose && matches!(other, Value::Symbol(_) | Value::Null | Value::Undefined) {
            return Ok(BuiltinStep::Return(Value::Boolean(
                op == BinaryOp::NotEqual,
            )));
        }
        let rhs = match other {
            Value::BigInt(id) => Operand::BigInt(id),
            Value::String(id) => Operand::String(heap.string(id)?),
            Value::Number(_) | Value::Boolean(_) | Value::Undefined | Value::Null => {
                let number =
                    coerce::to_number(host, budget, heap, other)?.ok_or(Fault::InvalidState)?;
                Operand::Number(number)
            }
            Value::Symbol(_) => return Ok(TYPE_ERROR),
            Value::Object(_) => return Err(Fault::InvalidState),
        };
        let mut order = pin!(bigint_ops::compare(host, budget, integers, id, rhs)).await?;
        if !integer_first {
            order = order.map(Ordering::reverse);
        }
        return Ok(BuiltinStep::Return(Value::Boolean(operators::comparison(
            op, order,
        ))));
    }
    let Value::BigInt(rhs) = other else {
        return Ok(TYPE_ERROR);
    };
    pin!(bigint_ops::binary(host, budget, integers, op, id, rhs)).await
}
