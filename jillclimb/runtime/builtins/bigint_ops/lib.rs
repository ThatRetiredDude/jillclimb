//! `BigInt` operations on evaluated primitive operands in one realm.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint::{Arithmetic, BigInt, Calculation, Error, Power};
use jillclimb_bigint_bits::{BitPlan, Bitwise, Shift, Width};
use jillclimb_bigint_store::{BigIntHost, BigInts, Fuel, Prepared};
use jillclimb_bytecode::{NumericOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_policy::{Budget, Fault, Reservation, Resource, live};
use jillclimb_value::{BigIntId, Value};

/// The three primitive cases that can be compared mathematically with an
/// integer after the caller has performed any required coercions.
#[derive(Clone, Copy)]
pub enum Operand<'a> {
    BigInt(BigIntId),
    Number(f64),
    String(&'a [u16]),
}

enum Operation<'a> {
    Unary(Arithmetic, BigInt<'a>, BigIntId),
    Binary(NumericOp, BigIntId, BigIntId),
    Truncate(Width, BigInt<'a>),
    TruncateId(Width, BigIntId),
}

impl Operation<'_> {
    async fn compute<H>(
        self,
        host: &H,
        budget: &mut Budget,
        store: &mut BigInts<H>,
    ) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        match pin!(self.stage(host, &mut memory, store)).await? {
            Ok(result) => result.commit(|| {}).map(Ok),
            Err(kind) => Ok(Err(kind)),
        }
    }

    /// Leave publication to the caller. Width conversion can have a
    /// second host workspace holding its parsed operand.
    async fn stage<'a, H>(
        self,
        host: &'a H,
        memory: &'a mut Reservation<'_>,
        store: &'a mut BigInts<H>,
    ) -> Result<Result<Prepared<'a, H>, ErrorKind>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        let Planned { plan, capacity } = match self.plan(admit(host, memory, store)?) {
            Ok(Ok(planned)) => planned,
            Ok(Err(kind)) => return Ok(Err(kind)),
            Err(error) => return Err(error),
        };
        let mut buffer =
            pin!(memory.extend_storage(host, capacity, || host.bigint_buffer(capacity))).await?;
        let dest = buffer.as_mut();
        memory.check(host)?;
        if dest.len() != capacity {
            return Err(Fault::Capacity);
        }
        let tick = &mut Fuel::new(host, memory);
        let value = match &plan {
            Plan::Arithmetic(op) => pin!(op.apply(dest, tick)).await,
            Plan::Bits(op) => pin!(op.apply(dest, tick)).await,
            Plan::Power(op) => pin!(op.apply(dest, tick)).await,
        }
        .map_err(fault)?;
        if !BigInts::<H>::fits_result(value.limbs().len()) {
            return Ok(Err(ErrorKind::Range));
        }
        let prepared = pin!(store.prepare(host, memory, value)).await;
        match prepared {
            Ok(result) => result.release(buffer).map(Ok),
            Err(error) => Err(error),
        }
    }

    /// Finish operand and size checks before polling an allocation or
    /// interning the result on an imported module's guest stack.
    fn plan<'a, H>(
        &'a self,
        mut input: Operands<'a, '_, H>,
    ) -> Result<Result<Planned<'a>, ErrorKind>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        let plan = match self {
            Self::Unary(op, lhs, id) => {
                Plan::Arithmetic(op.plan(*lhs, input.get(*id)?).map_err(planning_fault)?)
            }
            Self::Truncate(width, value) => Plan::Bits(width.plan(*value)),
            Self::TruncateId(width, id) => Plan::Bits(width.plan(input.get(*id)?)),
            Self::Binary(op, left, right) => {
                let (lhs, rhs) = input.pair(*left, *right)?;
                let plan = match op {
                    NumericOp::Add => Arithmetic::Add.plan(lhs, rhs).map(Plan::Arithmetic),
                    NumericOp::Subtract => {
                        Arithmetic::Subtract.plan(lhs, rhs).map(Plan::Arithmetic)
                    }
                    NumericOp::Multiply => {
                        Arithmetic::Multiply.plan(lhs, rhs).map(Plan::Arithmetic)
                    }
                    NumericOp::Divide => Arithmetic::Divide.plan(lhs, rhs).map(Plan::Arithmetic),
                    NumericOp::Remainder => {
                        Arithmetic::Remainder.plan(lhs, rhs).map(Plan::Arithmetic)
                    }
                    NumericOp::BitAnd => Bitwise::And.plan(lhs, rhs).map(Plan::Bits),
                    NumericOp::BitOr => Bitwise::Or.plan(lhs, rhs).map(Plan::Bits),
                    NumericOp::BitXor => Bitwise::Xor.plan(lhs, rhs).map(Plan::Bits),
                    NumericOp::UnsignedRightShift => return Ok(Err(ErrorKind::Type)),
                    NumericOp::LeftShift => Shift::Left.plan(lhs, rhs).map(Plan::Bits),
                    NumericOp::RightShift => Shift::Right.plan(lhs, rhs).map(Plan::Bits),
                    NumericOp::Exponentiate => Power::new(lhs, rhs).map(Plan::Power),
                };
                match plan {
                    Ok(plan) => plan,
                    Err(Error::ZeroDivisor | Error::NegativeExponent) => {
                        return Ok(Err(ErrorKind::Range));
                    }
                    // Powers of zero and either unit, and right shifts wider
                    // than the input, are already handled by their planners.
                    Err(Error::SizeOverflow)
                        if matches!(
                            op,
                            NumericOp::Exponentiate | NumericOp::LeftShift | NumericOp::RightShift
                        ) =>
                    {
                        return Ok(Err(ErrorKind::Range));
                    }
                    Err(error) => return Err(planning_fault(error)),
                }
            }
        };
        let (capacity, minimum) = match &plan {
            Plan::Arithmetic(op) => (op.capacity(), 0),
            Plan::Bits(op) => (op.capacity(), op.minimum()),
            Plan::Power(op) => (op.capacity(), op.minimum()),
        };
        if !BigInts::<H>::fits_result(minimum) {
            return Ok(Err(ErrorKind::Range));
        }
        input.store.check_size(minimum)?;
        Ok(Ok(Planned { plan, capacity }))
    }
}

/// Operand planning can return a guest error without allocating or
/// charging a limb. Observe the payer after even a rejected host loan.
struct Operands<'a, 'f, H: BigIntHost> {
    store: &'a BigInts<H>,
    fuel: Fuel<'f, H>,
}

impl<'a, H: BigIntHost> Operands<'a, '_, H> {
    fn get(&mut self, id: BigIntId) -> Result<BigInt<'a>, Fault<H::Error>> {
        let integer = self.store.get(id);
        self.fuel.check()?;
        integer
    }

    /// Resolve both IDs against the same backing. Zero never requires storage.
    fn pair(
        &mut self,
        left: BigIntId,
        right: BigIntId,
    ) -> Result<(BigInt<'a>, BigInt<'a>), Fault<H::Error>> {
        if left.index() == 0 && right.index() == 0 {
            return Ok((BigInt::ZERO, BigInt::ZERO));
        }
        let view = self.store.view();
        self.fuel.check()?;
        let view = view?;
        Ok((view.get(left)?, view.get(right)?))
    }
}

struct Planned<'a> {
    plan: Plan<'a>,
    capacity: usize,
}

/// Retain the checked operands across the host storage request. In
/// particular, a second host view cannot change the admitted operation.
enum Plan<'a> {
    Arithmetic(Calculation<'a>),
    Bits(BitPlan<'a>),
    Power(Power<'a>),
}

/// Keep the text that determined the allocation with the scratch buffer.
struct Parser<'a, H: BigIntHost> {
    input: Input<'a, H>,
    memory: Reservation<'a>,
}

impl<'a, H: BigIntHost> Parser<'a, H> {
    async fn new(
        host: &H,
        budget: &'a mut Budget,
        units: &'a [u16],
    ) -> Result<Self, Fault<H::Error>> {
        // The host initializes the whole buffer even if parsing rejects the
        // first digit. Charge that work separately from the reservation.
        let size = jillclimb_bigint_convert::parse_capacity(units.len());
        budget.charge_fuel(host, size).await?;
        let (buffer, memory) =
            pin!(budget.storage(host, size, || host.bigint_buffer(size))).await?;
        Ok(Self {
            input: Input { units, buffer },
            memory,
        })
    }

    /// Even a comparison or syntax reply must observe the temporary
    /// allocation's destructor before returning to the caller.
    fn retire(mut self, host: &H) -> Result<(), Fault<H::Error>> {
        drop(self.input);
        self.memory.check(host)
    }
}

/// Staging copies the magnitude. Only the original payer must remain
/// borrowed afterward, so the host buffer can be released before dispatch.
struct Input<'a, H: BigIntHost> {
    units: &'a [u16],
    buffer: H::BigIntBuffer,
}

impl<H: BigIntHost> Input<'_, H> {
    async fn parse(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<BigInt<'_>>, Fault<H::Error>> {
        let dest = self.buffer.as_mut();
        budget.check(host)?;
        if dest.len() != jillclimb_bigint_convert::parse_capacity(self.units.len()) {
            return Err(Fault::Capacity);
        }
        let result = pin!(jillclimb_bigint_convert::parse(
            self.units,
            dest,
            &mut Fuel::new(host, budget)
        ))
        .await;
        match result {
            Ok(value) => Ok(Some(value)),
            Err(Error::InvalidSyntax) => Ok(None),
            Err(error) => Err(fault(error)),
        }
    }
}

/// Copy a verified unsigned bytecode constant into this realm. Signs
/// are unary operations in source. No source parsing occurs at execution.
pub async fn constant<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    limbs: &[[u8; 4]],
) -> Result<BigIntId, Fault<H::Error>>
where
    H: BigIntHost,
{
    admit(host, budget, store)?;
    let size = limbs.len();
    store.check_size(size)?;
    if size == 0 {
        return Ok(BigIntId::new(0));
    }
    budget.charge_fuel(host, size).await?;
    store
        .create(host, budget, size, |_, dest, mut meter| {
            for (word, bytes) in dest.iter_mut().zip(limbs) {
                meter.check().map_err(Error::Interrupted)?;
                *word = u32::from_le_bytes(*bytes);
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

/// Release the host scratch buffer before publishing a dependent write.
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
    admit(host, budget, store)?;
    let mut parser = pin!(Parser::new(host, budget, units)).await?;
    let guard = &mut *parser.memory;
    let Some(value) = pin!(parser.input.parse(host, guard)).await? else {
        parser.retire(host)?;
        return Ok(None);
    };
    let integer = pin!(store.prepare(host, guard, value)).await?;
    let integer = integer.release(parser.input.buffer)?;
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
    admit(host, budget, store)?;
    let Some(plan) = jillclimb_bigint_convert::Integral::new(number) else {
        return Ok(None);
    };
    let id = store
        .create(host, budget, plan.capacity(), |_, dest, mut meter| {
            plan.write(dest, &mut || meter.charge())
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
    let mut input = admit(host, budget, store)?;
    let integer = input.get(id)?;
    jillclimb_bigint_convert::to_number(integer, &mut || budget.charge(host, Resource::Fuel, 1))
}

/// Bind a local index to the table before any width calculation suspends.
pub async fn truncate<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    input: BigIntId,
    bits: usize,
    signed: bool,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: BigIntHost,
{
    admit(host, budget, store)?;
    pin!(Operation::TruncateId(width(bits, signed), input).compute(host, budget, store)).await
}

/// Truncate borrowed limbs without first publishing an intermediate integer.
pub async fn truncate_value<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    input: BigInt<'_>,
    bits: usize,
    signed: bool,
) -> Result<Result<BigIntId, ErrorKind>, Fault<H::Error>>
where
    H: BigIntHost,
{
    admit(host, budget, store)?;
    pin!(Operation::Truncate(width(bits, signed), input).compute(host, budget, store)).await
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
    admit(host, budget, store)?;
    let mut parser = pin!(Parser::new(host, budget, units)).await?;
    let guard = &mut *parser.memory;
    let Some(value) = pin!(parser.input.parse(host, guard)).await? else {
        parser.retire(host)?;
        return Ok(Err(ErrorKind::Syntax));
    };
    let op = Operation::Truncate(width(bits, signed), value);
    let result = pin!(op.stage(host, &mut parser.memory, store)).await?;
    match result {
        Ok(integer) => integer.release(parser.input.buffer)?.commit(|| {}).map(Ok),
        Err(kind) => {
            drop(result);
            parser.retire(host)?;
            Ok(Err(kind))
        }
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
    match right {
        Operand::BigInt(id) => {
            let (lhs, rhs) = admit(host, budget, store)?.pair(left, id)?;
            Ok(Some(lhs.compare(rhs, &mut Fuel::new(host, budget)).await?))
        }
        Operand::Number(number) => {
            let lhs = admit(host, budget, store)?.get(left)?;
            jillclimb_bigint_convert::compare_number(lhs, number, &mut || {
                budget.charge(host, Resource::Fuel, 1)
            })
        }
        Operand::String(units) => {
            let lhs = admit(host, budget, store)?.get(left)?;
            let mut parser = pin!(Parser::new(host, budget, units)).await?;
            let guard = &mut *parser.memory;
            let parsed = pin!(parser.input.parse(host, guard)).await?;
            let order = match parsed {
                Some(rhs) => Some(lhs.compare(rhs, &mut Fuel::new(host, guard)).await?),
                None => None,
            };
            parser.retire(host)?;
            Ok(order)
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
    let (operation, lhs) = {
        let mut input = admit(host, budget, store)?;
        let mut checked = |result| {
            input.get(id)?;
            result
        };
        match op {
            UnaryOp::Increment => (Arithmetic::Add, BigInt::ONE),
            UnaryOp::Decrement => (Arithmetic::Add, BigInt::NEG_ONE),
            UnaryOp::Minus => (Arithmetic::Subtract, BigInt::ZERO),
            UnaryOp::BitNot => (Arithmetic::Subtract, BigInt::NEG_ONE),
            UnaryOp::Plus => return checked(Ok(BuiltinStep::Error(ErrorKind::Type))),
            UnaryOp::Void => return checked(Ok(BuiltinStep::Return(Value::Undefined))),
            UnaryOp::Not => {
                return Ok(BuiltinStep::Return(Value::Boolean(
                    input.get(id)?.limbs().is_empty(),
                )));
            }
            UnaryOp::ToNumeric => return checked(Ok(BuiltinStep::Return(Value::BigInt(id)))),
            // typeof is handled by the string-aware operator dispatcher.
            UnaryOp::Typeof => return checked(Err(Fault::Unsupported)),
            _ => return checked(Err(Fault::InvalidState)),
        }
    };
    let result = pin!(Operation::Unary(operation, lhs, id).compute(host, budget, store)).await?;
    Ok(completion(result))
}

/// Apply a numeric binary operator after both operands have been converted
/// to the same numeric type. Guest errors bypass storage requests.
pub async fn binary<H>(
    host: &H,
    budget: &mut Budget,
    store: &mut BigInts<H>,
    op: NumericOp,
    left: BigIntId,
    right: BigIntId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BigIntHost,
{
    admit(host, budget, store)?;
    let result = pin!(Operation::Binary(op, left, right).compute(host, budget, store)).await?;
    Ok(completion(result))
}

const fn width(bits: usize, signed: bool) -> Width {
    if signed {
        Width::Signed(bits)
    } else {
        Width::Unsigned(bits)
    }
}

/// IDs name slots local to a realm. Check the payer even on paths
/// that return an operand or guest error without interning a new ID.
fn admit<'a, 'f, H>(
    host: &'f H,
    budget: &'f mut Budget,
    store: &'a BigInts<H>,
) -> Result<Operands<'a, 'f, H>, Fault<H::Error>>
where
    H: BigIntHost,
{
    budget.check(host)?;
    store.check_account(budget)?;
    Ok(Operands {
        store,
        fuel: Fuel::new(host, budget),
    })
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
        Error::InvalidSyntax | Error::ZeroDivisor | Error::NegativeExponent => Fault::InvalidState,
    }
}
