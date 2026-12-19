//! Guest unary and binary operators on already evaluated operands.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{BinaryKind, BinaryOp, Comparison, NumericOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::{Text, ascii_string, compare_strings, to_boolean, to_number};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{BigIntId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// A completed `ToNumeric` conversion. A right-hand callback can retain this
/// without deferring any observable work on the left-hand operand.
#[derive(Clone, Copy, Debug)]
pub struct Numeric(Converted);

impl Numeric {
    pub fn convert<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::BigInt(id) = value {
            return Ok(Some(Self(Converted::BigInt(id))));
        }
        Ok(to_number(host, budget, heap, value)?.map(|n| Self(Converted::Number(n))))
    }

    /// A mixed-type rejection must follow both conversions, even if a
    /// `BigInt` on one side already rules out Number arithmetic.
    pub const fn pair(self, right: Self) -> NumericPair {
        match (self.0, right.0) {
            (Converted::Number(a), Converted::Number(b)) => NumericPair::Numbers(a, b),
            (Converted::BigInt(a), Converted::BigInt(b)) => NumericPair::BigInts(a, b),
            (Converted::Number(n), Converted::BigInt(_))
            | (Converted::BigInt(_), Converted::Number(n)) => NumericPair::Mixed(n),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Converted {
    Number(f64),
    BigInt(BigIntId),
}

pub enum NumericPair {
    Numbers(f64, f64),
    BigInts(BigIntId, BigIntId),
    Mixed(f64),
}

pub async fn unary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    op: UnaryOp,
    value: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let result = match op {
        UnaryOp::Void => Value::Undefined,
        UnaryOp::Not => Value::Boolean(!to_boolean(heap, value)?),
        UnaryOp::Typeof => {
            let name: &[u8] = match value {
                Value::Undefined => b"undefined",
                Value::Boolean(_) => b"boolean",
                Value::Number(_) => b"number",
                Value::String(_) => b"string",
                Value::BigInt(_) => b"bigint",
                Value::Symbol(_) => b"symbol",
                Value::Object(id) => {
                    let kind = heap.kind(id)?;
                    if kind.is_html_dda() {
                        b"undefined"
                    } else if kind.is_callable() {
                        b"function"
                    } else {
                        b"object"
                    }
                }
                Value::Null => b"object",
            };
            Value::String(pin!(ascii_string(host, budget, heap, name)).await?)
        }
        UnaryOp::ToNumeric if matches!(value, Value::BigInt(_)) => value,
        UnaryOp::Plus
        | UnaryOp::Minus
        | UnaryOp::BitNot
        | UnaryOp::ToNumeric
        | UnaryOp::Increment
        | UnaryOp::Decrement => {
            if op != UnaryOp::Plus && matches!(value, Value::BigInt(_)) {
                return Err(Fault::Unsupported);
            }
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            jillclimb_operators::unary(op, Value::Number(number))?
        }
        _ => return Err(Fault::InvalidState),
    };
    Ok(BuiltinStep::Return(result))
}

pub async fn binary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    op: BinaryOp,
    left: Value,
    right: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let op = match op.kind() {
        BinaryKind::In | BinaryKind::InstanceOf => {
            if matches!(right, Value::Object(_)) {
                return Err(Fault::Unsupported);
            }
            return Ok(TYPE_ERROR);
        }
        BinaryKind::StrictEqual | BinaryKind::StrictNotEqual => {
            let result = (left == right) == (op == BinaryOp::StrictEqual);
            return Ok(BuiltinStep::Return(Value::Boolean(result)));
        }
        BinaryKind::Compare(op) => return compare_primitives(host, budget, heap, op, left, right),
        BinaryKind::Numeric(op) => op,
    };
    // The resumable operand driver must first apply ToPrimitive.
    if matches!(left, Value::Object(_)) || matches!(right, Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
        return Ok(TYPE_ERROR);
    }
    if op == NumericOp::Add
        && (matches!(left, Value::String(_)) || matches!(right, Value::String(_)))
    {
        return pin!(concatenate(host, budget, heap, left, right)).await;
    }
    let Some(left) = Numeric::convert(host, budget, heap, left)? else {
        return Ok(TYPE_ERROR);
    };
    let Some(right) = Numeric::convert(host, budget, heap, right)? else {
        return Ok(TYPE_ERROR);
    };
    match left.pair(right) {
        NumericPair::Numbers(a, b) => {
            Ok(BuiltinStep::Return(jillclimb_operators::numeric(op, a, b)))
        }
        NumericPair::Mixed(_) => Ok(TYPE_ERROR),
        // The resumable operand driver owns access to the integer store.
        NumericPair::BigInts(..) => Err(Fault::Unsupported),
    }
}

pub fn compare_primitives<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    op: Comparison,
    left: Value,
    right: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(result) = direct_equality(heap, op, left, right)? {
        return Ok(BuiltinStep::Return(Value::Boolean(result)));
    }
    if matches!(left, Value::Object(_)) || matches!(right, Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
        if op.loose() {
            return Ok(BuiltinStep::Return(Value::Boolean(
                op == Comparison::NotEqual,
            )));
        }
        return Ok(TYPE_ERROR);
    }
    let order = if let (Value::String(a), Value::String(b)) = (left, right) {
        Some(compare_strings(
            host,
            budget,
            heap.string(a)?,
            heap.string(b)?,
        )?)
    } else if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
        return Err(Fault::Unsupported);
    } else {
        let left = to_number(host, budget, heap, left)?.ok_or(Fault::InvalidState)?;
        let right = to_number(host, budget, heap, right)?.ok_or(Fault::InvalidState)?;
        left.partial_cmp(&right)
    };
    Ok(BuiltinStep::Return(Value::Boolean(
        jillclimb_operators::comparison(op, order),
    )))
}

/// Annex B `IsLooselyEqual` compares a web host object directly to null
/// and undefined. It must never request `ToPrimitive` for this pair.
pub fn direct_equality<H>(
    heap: &Heap<H>,
    op: Comparison,
    left: Value,
    right: Value,
) -> Result<Option<bool>, Fault<H::Error>>
where
    H: HeapHost,
{
    if !op.loose() {
        return Ok(None);
    }
    if let (Value::Object(id), Value::Undefined | Value::Null)
    | (Value::Undefined | Value::Null, Value::Object(id)) = (left, right)
    {
        let equal = heap.kind(id)?.is_html_dda();
        return Ok(Some(equal == (op == Comparison::Equal)));
    }
    Ok(jillclimb_operators::loose_equality(left, right)
        .map(|equal| equal == (op == Comparison::Equal)))
}

async fn concatenate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    left: Value,
    right: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 2).await?;
    let a = Text::converted(left)?;
    let b = Text::converted(right)?;
    let strings = heap.strings()?;
    let first = a.units(strings)?.len();
    let second = b.units(strings)?.len();
    if first == 0 && matches!(right, Value::String(_)) {
        return Ok(BuiltinStep::Return(right));
    }
    if second == 0 && matches!(left, Value::String(_)) {
        return Ok(BuiltinStep::Return(left));
    }
    let prefix = if let Value::String(id) = left
        && first > 1
    {
        Some(id)
    } else {
        None
    };
    let len = if prefix.is_some_and(|id| strings.can_extend(id)) {
        second
    } else {
        first.checked_add(second).ok_or(Fault::Overflow)?
    };
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let id = heap.generate_string(host, budget, prefix, len, |strings, output, budget| {
        let parts: &[&Text] = if prefix.is_some() { &[&b] } else { &[&a, &b] };
        for text in parts {
            for chunk in text.units(strings)?.chunks(256) {
                budget.charge(host, Resource::Fuel, chunk.len())?;
                for &unit in chunk {
                    output.push(unit).map_err(Fault::widen)?;
                }
            }
        }
        Ok(())
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}
