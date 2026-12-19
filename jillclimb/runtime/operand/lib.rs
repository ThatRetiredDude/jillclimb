//! Evaluate operator operands in specification order using explicit guest
//! continuations for observable coercions. Pin nested futures in place
//! to avoid large copies in native poll frames.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_ops::Operand;
use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_bytecode::{BinaryKind, BinaryOp, Comparison, NumericOp, UnaryOp};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_expressions::{Numeric, NumericPair};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{BigIntId, ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only the operand that remains live across a callback is stored.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Continuation);

#[derive(Clone, Copy, Debug)]
enum Continuation {
    Instance(jillclimb_instanceof::Resume),
    Has(PendingGetter<()>),
    Convert(PendingIntegers<Target>, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Target {
    String,
    In(ObjectId),
    Unary(UnaryOp),
    LeftNumeric(NumericOp, Value),
    LeftCompare(Comparison, Value),
    Add(Value),
    Compare(Comparison, Value),
    Numeric(NumericOp, Numeric),
}

// Finish coercion before arithmetic allocates or interns a new BigInt.
// A suspended guest conversion cannot supply a numeric operand pair.
enum Ready {
    Unary(UnaryOp, Value),
    Numeric(NumericOp, NumericPair),
    Step(CallStep<Resume>),
}

impl Target {
    const fn hint(self) -> Option<Hint> {
        match self {
            Self::Unary(UnaryOp::Typeof | UnaryOp::Not | UnaryOp::Void) => None,
            Self::String | Self::In(_) => Some(Hint::String),
            Self::LeftNumeric(NumericOp::Add, _) | Self::Add(_) => Some(Hint::Default),
            Self::LeftCompare(op, _) | Self::Compare(op, _) => Some(if op.loose() {
                Hint::Default
            } else {
                Hint::Number
            }),
            Self::Unary(_) | Self::LeftNumeric(..) | Self::Numeric(..) => Some(Hint::Number),
        }
    }

    // The hook may grow the table. Only its original table can recover a
    // retained BigInt, even when another table has the same payer and IDs.
    fn suspend<H>(
        self,
        integers: &mut BigInts<H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        step.try_map_resume(|resume| {
            Ok(Resume(Continuation::Convert(
                integers.suspend(self)?,
                resume,
            )))
        })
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
    let target = match op.kind() {
        BinaryKind::StrictEqual | BinaryKind::StrictNotEqual => {
            let result = (left == right) == (op == BinaryOp::StrictEqual);
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
                result,
            ))));
        }
        BinaryKind::Compare(op) => {
            if let Some(result) = jillclimb_expressions::direct_equality(heap, op, left, right)? {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
                    result,
                ))));
            }
            Target::LeftCompare(op, right)
        }
        BinaryKind::Numeric(op) => Target::LeftNumeric(op, right),
        BinaryKind::InstanceOf => {
            let step = pin!(jillclimb_instanceof::operator(
                host, budget, heap, left, right
            ))
            .await?;
            return Ok(step.map_resume(|resume| Resume(Continuation::Instance(resume))));
        }
        BinaryKind::In => {
            let Value::Object(object) = right else {
                return Ok(CallStep::Complete(TYPE_ERROR));
            };
            Target::In(object)
        }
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
        Continuation::Has(owner) => {
            owner.enter(heap)?;
            heap.check_payer(budget)?;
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
            let target = target.enter(integers)?;
            integers.check_account(budget)?;
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, resume, result
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return target.suspend(integers, step);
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
    target: Target,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let ready = pin!(convert(host, budget, heap, integers, target, value)).await;
    match ready {
        Ok(Ready::Unary(op, value)) => {
            let result = if let Value::BigInt(id) = value
                && op != UnaryOp::Typeof
            {
                pin!(jillclimb_bigint_ops::unary(host, budget, integers, op, id)).await?
            } else {
                pin!(jillclimb_expressions::unary(host, budget, heap, op, value)).await?
            };
            Ok(CallStep::Complete(result))
        }
        Ok(Ready::Numeric(op, pair)) => pin!(apply(host, budget, heap, integers, op, pair))
            .await
            .map(CallStep::Complete),
        Ok(Ready::Step(step)) => Ok(step),
        Err(fault) => Err(fault),
    }
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    mut target: Target,
    mut value: Value,
) -> Result<Ready, Fault<H::Error>>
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
                return target.suspend(integers, step).map(Ready::Step);
            };
            value = primitive;
        }
        let result = match target {
            Target::String => {
                let id = if let Value::BigInt(id) = value {
                    let integer = integers.get(id)?;
                    pin!(jillclimb_bigint_format::format(
                        host,
                        budget,
                        heap,
                        integer,
                        jillclimb_bigint_format::Radix::DECIMAL
                    ))
                    .await?
                } else if let Some(id) =
                    pin!(jillclimb_coerce::to_string(host, budget, heap, value)).await?
                {
                    id
                } else {
                    return Ok(Ready::Step(CallStep::Complete(TYPE_ERROR)));
                };
                BuiltinStep::Return(Value::String(id))
            }
            Target::Unary(op) => return Ok(Ready::Unary(op, value)),
            Target::In(object) => {
                let step = pin!(membership(host, budget, heap, integers, object, value)).await?;
                return step
                    .try_map_resume(|()| Ok(Resume(Continuation::Has(heap.suspend_getter(())?))))
                    .map(Ready::Step);
            }
            Target::LeftCompare(op, right) => {
                target = Target::Compare(op, value);
                value = right;
                continue;
            }
            Target::LeftNumeric(op, right) => {
                // Addition needs both primitives to choose concatenation.
                // All other numeric operators finish ToNumeric on the left
                // before invoking any right-hand hook.
                target = if op == NumericOp::Add {
                    Target::Add(value)
                } else {
                    let Some(left) = Numeric::convert(host, budget, heap, value)? else {
                        return Ok(Ready::Step(CallStep::Complete(TYPE_ERROR)));
                    };
                    Target::Numeric(op, left)
                };
                value = right;
                continue;
            }
            Target::Add(left) => {
                if matches!(left, Value::String(_)) || matches!(value, Value::String(_)) {
                    pin!(concatenate(host, budget, heap, integers, left, value)).await?
                } else {
                    let Some(left) = Numeric::convert(host, budget, heap, left)? else {
                        return Ok(Ready::Step(CallStep::Complete(TYPE_ERROR)));
                    };
                    target = Target::Numeric(NumericOp::Add, left);
                    continue;
                }
            }
            Target::Compare(op, left) => {
                pin!(compare(host, budget, heap, integers, op, left, value)).await?
            }
            Target::Numeric(op, left) => {
                let Some(right) = Numeric::convert(host, budget, heap, value)? else {
                    return Ok(Ready::Step(CallStep::Complete(TYPE_ERROR)));
                };
                return Ok(Ready::Numeric(op, left.pair(right)));
            }
        };
        return Ok(Ready::Step(CallStep::Complete(result)));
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
    if let Value::BigInt(id) = value
        && id != BigIntId::new(0)
    {
        let n = integers.get(id)?;
        let size = jillclimb_bigint_format::capacity(n, jillclimb_bigint_format::Radix::DECIMAL)?;
        pin!(heap.reserve(host, budget, 1, size)).await?;
        let mut scratch = heap.batch();
        let id = pin!(jillclimb_bigint_format::format_in(
            host,
            budget,
            &mut scratch,
            n,
            jillclimb_bigint_format::Radix::DECIMAL
        ))
        .await?;
        return jillclimb_proxy_trap::has_staged(host, budget, scratch, object, id);
    }
    if matches!(value, Value::Object(_)) {
        return Err(Fault::InvalidState);
    }
    let text = match jillclimb_coerce::PrimitiveKey::new(value)? {
        jillclimb_coerce::PrimitiveKey::Stored(key) => {
            return jillclimb_proxy_trap::has_key(host, budget, heap, object, key);
        }
        jillclimb_coerce::PrimitiveKey::Inline(value) => value.spell()?,
    };
    let units = text.units()?;
    pin!(jillclimb_proxy_trap::has_named(
        host, budget, heap, object, units
    ))
    .await
}

async fn concatenate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    left: Value,
    right: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (id, text, integer_first) = match (left, right) {
        (Value::BigInt(id), Value::String(text)) => (id, text, true),
        (Value::String(text), Value::BigInt(id)) => (id, text, false),
        _ => {
            return pin!(jillclimb_expressions::binary(
                host,
                budget,
                heap,
                BinaryOp::Add,
                left,
                right
            ))
            .await;
        }
    };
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
    Ok(BuiltinStep::Return(Value::String(result)))
}

async fn compare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    op: Comparison,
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
        budget.check(host)?;
        return jillclimb_expressions::compare_primitives(host, budget, heap, op, left, right);
    };
    if op.loose() && matches!(other, Value::Symbol(_) | Value::Null | Value::Undefined) {
        return Ok(BuiltinStep::Return(Value::Boolean(
            op == Comparison::NotEqual,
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
    Ok(BuiltinStep::Return(Value::Boolean(
        jillclimb_operators::comparison(op, order),
    )))
}

async fn apply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    op: NumericOp,
    operands: NumericPair,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (id, rhs) = match operands {
        NumericPair::Numbers(a, b) => {
            return Ok(BuiltinStep::Return(jillclimb_operators::numeric(op, a, b)));
        }
        NumericPair::BigInts(a, b) => (a, b),
        NumericPair::Mixed(number) => {
            let reason = if number.is_nan() {
                "cannot mix BigInt with NaN"
            } else if number.is_infinite() {
                "cannot mix BigInt with infinity"
            } else {
                "cannot mix BigInt and Number"
            };
            let error = pin!(Diagnostic::Type(reason).create(host, budget, heap)).await?;
            return Ok(BuiltinStep::Throw(Value::Object(error)));
        }
    };
    if op == NumericOp::Exponentiate && integers.get(rhs)?.negative() {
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
