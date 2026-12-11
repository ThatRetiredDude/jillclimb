//! `BigInt` operations on evaluated primitive operands in one realm.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint::{Arithmetic, BigInt, Error, Power};
use jillclimb_bigint_bits::{Bitwise, Shift, Width};
use jillclimb_bigint_store::{BigIntHost, BigInts, Fuel, Prepared};
use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_policy::{Budget, Fault, Reservation, Resource};
use jillclimb_value::{BigIntId, Value};

/// The three primitive cases that can be compared mathematically with an
/// integer after the caller has performed any required coercions.
#[derive(Clone, Copy)]
pub enum Operand<'a> {
    BigInt(BigIntId),
    Number(f64),
    String(&'a [u16]),
}

/// A primitive conversion used as an intermediate need not enter the realm.
#[derive(Clone, Copy)]
pub enum Integer<'a> {
    Stored(BigIntId),
    Borrowed(BigInt<'a>),
}

impl Integer<'_> {
    fn get<'a, H>(&'a self, store: &'a BigInts<H>) -> Result<BigInt<'a>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        match self {
            Self::Stored(id) => store.get(*id),
            Self::Borrowed(value) => Ok(*value),
        }
    }
}

impl From<BigIntId> for Integer<'_> {
    fn from(id: BigIntId) -> Self {
        Self::Stored(id)
    }
}

impl<'a> From<BigInt<'a>> for Integer<'a> {
    fn from(value: BigInt<'a>) -> Self {
        Self::Borrowed(value)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Arithmetic(Arithmetic),
    Bitwise(Bitwise),
    Shift(Shift),
    Power,
    Truncate(Width),
}

impl Operation {
    fn plan(self, left: BigInt<'_>, right: BigInt<'_>) -> Result<Plan, Error> {
        let mut minimum = 0;
        let capacity = match self {
            Self::Arithmetic(op) => op.capacity(left, right)?,
            Self::Bitwise(op) => op.capacity(left, right)?,
            Self::Shift(op) => {
                let size = op.capacity(left, right)?;
                // Left-shift sizes are exact. A right shift never exceeds
                // the original value's length, already in the store.
                if size > left.limbs().len() {
                    minimum = size;
                }
                size
            }
            Self::Truncate(width) => {
                let size = width.capacity(left);
                if size > left.limbs().len() {
                    minimum = size;
                }
                size
            }
            Self::Power => {
                let power = Power::new(left, right)?;
                minimum = power.minimum();
                power.capacity()
            }
        };
        Ok(Plan { capacity, minimum })
    }

    async fn compute<H>(
        self,
        host: &H,
        budget: &mut Budget,
        store: &mut BigInts<H>,
        plan: Plan,
        left: Integer<'_>,
        right: Integer<'_>,
    ) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        if !BigInts::<H>::fits_result(plan.minimum) {
            return Ok(Err(ErrorKind::Range));
        }
        store.check_size(plan.minimum)?;
        let capacity = plan.capacity;
        let (mut scratch, mut guard) =
            pin!(budget.storage(host, capacity, || host.bigint_buffer(capacity))).await?;
        let dest = scratch.as_mut();
        if dest.len() != capacity {
            return Err(Fault::Capacity);
        }
        let lhs = left.get(store)?;
        let rhs = right.get(store)?;
        let tick = &mut Fuel::new(host, &mut guard);
        let value = match self {
            Self::Arithmetic(op) => pin!(op.apply(lhs, rhs, dest, tick)).await,
            Self::Bitwise(op) => pin!(op.apply(lhs, rhs, dest, tick)).await,
            Self::Shift(op) => pin!(op.apply(lhs, rhs, dest, tick)).await,
            Self::Truncate(width) => pin!(width.apply(lhs, dest, tick)).await,
            Self::Power => {
                let power = Power::new(lhs, rhs).map_err(planning_fault)?;
                pin!(power.apply(dest, tick)).await
            }
        }
        .map_err(fault)?;
        if !BigInts::<H>::fits_result(value.limbs().len()) {
            return Ok(Err(ErrorKind::Range));
        }
        pin!(store.intern(host, &mut guard, value)).await.map(Ok)
    }
}

struct Plan {
    capacity: usize,
    minimum: usize,
}

/// Copy a verified unsigned bytecode constant into this realm. Signs
/// are unary operations in source. No source parsing occurs at execution.
pub async fn constant<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    mut limbs: impl ExactSizeIterator<Item = u32>,
) -> Result<BigIntId, Fault<H::Error>>
where
    H: BigIntHost,
{
    budget.check(host)?;
    let size = limbs.len();
    store.check_size(size)?;
    if size == 0 {
        if limbs.next().is_some() {
            return Err(Fault::InvalidState);
        }
        return Ok(BigIntId::new(0));
    }
    budget.charge_fuel(host, size).await?;
    store
        .create(host, budget, size, |_, dest, meter| {
            for word in &mut *dest {
                meter.check(host).map_err(Error::Interrupted)?;
                *word = limbs
                    .next()
                    .ok_or(Error::Interrupted(Fault::InvalidState))?;
            }
            if limbs.next().is_some() {
                return Err(Error::Interrupted(Fault::InvalidState));
            }
            BigInt::new(false, dest).ok_or(Error::Interrupted(Fault::InvalidState))
        })
        .await
        .map_err(fault)
}

/// An ill-formed string returns `None`. Host and quota errors are terminal.
pub fn from_string<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    units: &[u16],
) -> impl Future<Output = Result<Option<BigIntId>, Fault<H::Error>>>
where
    H: BigIntHost,
{
    from_string_with(host, budget, store, units, |integer| integer.commit(|| {}))
}

/// Consume a provisional integer before releasing conversion scratch.
/// Invalid input never invokes the callback.
pub async fn from_string_with<H, T>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    units: &[u16],
    commit: impl FnOnce(Prepared<'_, H>) -> Result<T, Fault<H::Error>>,
) -> Result<Option<T>, Fault<H::Error>>
where
    H: BigIntHost,
{
    let (mut scratch, mut guard) = pin!(parse_storage(host, budget, units.len())).await?;
    let Some(value) = pin!(parse(host, &mut guard, units, scratch.as_mut())).await? else {
        return Ok(None);
    };
    let integer = pin!(store.prepare(host, &mut guard, value)).await?;
    Ok(Some(commit(integer)?))
}

/// Explicit conversion by the `BigInt` function. A non-integral Number
/// returns `None` for the caller to raise a guest range error.
pub async fn from_number<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    number: f64,
) -> Result<Option<BigIntId>, Fault<H::Error>>
where
    H: BigIntHost,
{
    budget.check(host)?;
    let size = match jillclimb_bigint_convert::number_capacity(number) {
        Ok(size) => size,
        Err(Error::NonIntegral) => return Ok(None),
        Err(error) => return Err(planning_fault(error)),
    };
    let id = store
        .create(host, budget, size, |_, dest, meter| {
            jillclimb_bigint_convert::from_number(number, dest, &mut || {
                meter.charge(host, Resource::Fuel, 1)
            })
        })
        .await
        .map_err(fault)?;
    Ok(Some(id))
}

/// Explicit rounding by the Number function.
pub fn to_number<H>(
    host: &H,
    budget: &mut Budget,
    store: &BigInts<H>,
    id: BigIntId,
) -> Result<f64, Fault<H::Error>>
where
    H: BigIntHost,
{
    jillclimb_bigint_convert::to_number(store.get(id)?, &mut || {
        budget.charge(host, Resource::Fuel, 1)
    })
}

pub async fn truncate<'a, H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    input: impl Into<Integer<'a>>,
    bits: usize,
    signed: bool,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: BigIntHost,
{
    let width = if signed {
        Width::Signed(bits)
    } else {
        Width::Unsigned(bits)
    };
    budget.check(host)?;
    let input = input.into();
    let value = input.get(store)?;
    let op = Operation::Truncate(width);
    let plan = op.plan(value, BigInt::ZERO).map_err(planning_fault)?;
    pin!(op.compute(host, budget, store, plan, input, BigInt::ZERO.into())).await
}

/// The intermediate integer belongs only to scratch. A failed width
/// conversion cannot publish even the untruncated value.
pub async fn truncate_string<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    units: &[u16],
    bits: usize,
    signed: bool,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: BigIntHost,
{
    let (mut scratch, mut guard) = pin!(parse_storage(host, budget, units.len())).await?;
    let Some(value) = pin!(parse(host, &mut guard, units, scratch.as_mut())).await? else {
        return Ok(Err(ErrorKind::Syntax));
    };
    pin!(truncate(host, &mut guard, store, value, bits, signed)).await
}

/// The host initializes the whole buffer even if parsing rejects the first
/// digit. Charge that work separately from the temporary memory reservation.
async fn parse_storage<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    units: usize,
) -> Result<(H::BigIntBuffer, Reservation<'a>), Fault<H::Error>>
where
    H: BigIntHost,
{
    let size = jillclimb_bigint_convert::parse_capacity(units);
    budget.charge_fuel(host, size).await?;
    pin!(budget.storage(host, size, || host.bigint_buffer(size))).await
}

async fn parse<'a, H>(
    host: &H,
    budget: &mut Budget,
    units: &[u16],
    dest: &'a mut [u32],
) -> Result<Option<BigInt<'a>>, Fault<H::Error>>
where
    H: BigIntHost,
{
    if dest.len() != jillclimb_bigint_convert::parse_capacity(units.len()) {
        return Err(Fault::Capacity);
    }
    match pin!(jillclimb_bigint_convert::parse(
        units,
        dest,
        &mut Fuel::new(host, budget)
    ))
    .await
    {
        Ok(value) => Ok(Some(value)),
        Err(Error::InvalidSyntax) => Ok(None),
        Err(error) => Err(fault(error)),
    }
}

/// No new guest value is retained for a comparison. NaN and non-integer
/// strings are unordered, including for <= and >=.
pub async fn compare<H>(
    host: &H,
    budget: &mut Budget,
    store: &BigInts<H>,
    left: BigIntId,
    right: Operand<'_>,
) -> Result<Option<Ordering>, Fault<H::Error>>
where
    H: BigIntHost,
{
    let lhs = store.get(left)?;
    match right {
        Operand::BigInt(id) => Ok(Some(
            lhs.compare(store.get(id)?, &mut Fuel::new(host, budget))
                .await?,
        )),
        Operand::Number(number) => {
            jillclimb_bigint_convert::compare_number(lhs, number, &mut || {
                budget.charge(host, Resource::Fuel, 1)
            })
        }
        Operand::String(units) => {
            let (mut scratch, mut guard) = pin!(parse_storage(host, budget, units.len())).await?;
            let Some(rhs) = pin!(parse(host, &mut guard, units, scratch.as_mut())).await? else {
                return Ok(None);
            };
            Ok(Some(
                lhs.compare(rhs, &mut Fuel::new(host, &mut guard)).await?,
            ))
        }
    }
}

pub async fn unary<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    op: UnaryOp,
    id: BigIntId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BigIntHost,
{
    budget.check(host)?;
    let value = store.get(id)?;
    let (operation, lhs) = match op {
        UnaryOp::Plus => return Ok(BuiltinStep::Error(ErrorKind::Type)),
        UnaryOp::Void => return Ok(BuiltinStep::Return(Value::Undefined)),
        UnaryOp::Not => {
            return Ok(BuiltinStep::Return(Value::Boolean(
                value.limbs().is_empty(),
            )));
        }
        UnaryOp::ToNumeric => return Ok(BuiltinStep::Return(Value::BigInt(id))),
        UnaryOp::Increment => (Arithmetic::Add, BigInt::ONE),
        UnaryOp::Decrement => (Arithmetic::Add, BigInt::NEG_ONE),
        UnaryOp::Minus => (Arithmetic::Subtract, BigInt::ZERO),
        UnaryOp::BitNot => (Arithmetic::Subtract, BigInt::NEG_ONE),
        // typeof is handled by the string-aware operator dispatcher.
        UnaryOp::Typeof => return Err(Fault::Unsupported),
        _ => return Err(Fault::InvalidState),
    };
    let op = Operation::Arithmetic(operation);
    let plan = op.plan(lhs, value).map_err(planning_fault)?;
    let result = pin!(op.compute(host, budget, store, plan, lhs.into(), id.into())).await?;
    Ok(completion(result))
}

/// Apply a numeric binary operator after both operands have been converted
/// to the same numeric type. Guest errors bypass storage requests.
pub async fn binary<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    op: BinaryOp,
    left: BigIntId,
    right: BigIntId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BigIntHost,
{
    budget.check(host)?;
    let lhs = store.get(left)?;
    let rhs = store.get(right)?;
    let op = match op {
        BinaryOp::Add => Operation::Arithmetic(Arithmetic::Add),
        BinaryOp::Subtract => Operation::Arithmetic(Arithmetic::Subtract),
        BinaryOp::Multiply => Operation::Arithmetic(Arithmetic::Multiply),
        BinaryOp::Divide => Operation::Arithmetic(Arithmetic::Divide),
        BinaryOp::Remainder => Operation::Arithmetic(Arithmetic::Remainder),
        BinaryOp::BitAnd => Operation::Bitwise(Bitwise::And),
        BinaryOp::BitOr => Operation::Bitwise(Bitwise::Or),
        BinaryOp::BitXor => Operation::Bitwise(Bitwise::Xor),
        BinaryOp::UnsignedRightShift => return Ok(BuiltinStep::Error(ErrorKind::Type)),
        BinaryOp::LeftShift => Operation::Shift(Shift::Left),
        BinaryOp::RightShift => Operation::Shift(Shift::Right),
        BinaryOp::Exponentiate => Operation::Power,
        // The caller handles operations involving comparison or objects.
        BinaryOp::StrictEqual
        | BinaryOp::StrictNotEqual
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::LessEqual
        | BinaryOp::Greater
        | BinaryOp::GreaterEqual
        | BinaryOp::In
        | BinaryOp::InstanceOf => return Err(Fault::Unsupported),
        _ => return Err(Fault::InvalidState),
    };
    let plan = match op.plan(lhs, rhs) {
        Ok(plan) => plan,
        Err(Error::ZeroDivisor | Error::NegativeExponent) => {
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        // Powers of zero and either unit, and right shifts wider than
        // the input, are already handled by their size planners.
        Err(Error::SizeOverflow) if matches!(op, Operation::Power | Operation::Shift(_)) => {
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        Err(error) => return Err(planning_fault(error)),
    };
    let result = pin!(op.compute(host, budget, store, plan, left.into(), right.into())).await?;
    Ok(completion(result))
}

const fn completion(result: Result<BigIntId, ErrorKind>) -> BuiltinStep {
    match result {
        Ok(id) => BuiltinStep::Return(Value::BigInt(id)),
        Err(kind) => BuiltinStep::Error(kind),
    }
}

fn planning_fault<E>(error: Error) -> Fault<E> {
    if error == Error::SizeOverflow {
        Fault::Overflow
    } else {
        Fault::InvalidState
    }
}

fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Interrupted(cause) => cause,
        Error::SizeOverflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::InvalidRadix
        | Error::InvalidSyntax
        | Error::NonIntegral
        | Error::ZeroDivisor
        | Error::NegativeExponent => Fault::InvalidState,
    }
}
