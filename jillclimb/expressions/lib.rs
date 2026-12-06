//! Guest unary and binary operators on already evaluated operands.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::mem::discriminant;

use bytecode::{BinaryOp, UnaryOp};
use call::{BuiltinStep, ErrorKind};
use coerce::{Text, ascii_string, to_boolean, to_number, to_property_key};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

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
                Value::Object(id) if heap.kind(id)?.is_callable() => b"function",
                Value::Object(_) | Value::Null => b"object",
            };
            Value::String(ascii_string(host, budget, heap, name).await?)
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
            operators::unary(op, Value::Number(number))?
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
    if matches!(op, BinaryOp::In | BinaryOp::InstanceOf) {
        let Value::Object(object) = right else {
            return Ok(TYPE_ERROR);
        };
        if op == BinaryOp::InstanceOf {
            // TODO(anp) Route @@hasInstance through explicit call frames.
            return Err(Fault::Unsupported);
        }
        let key = to_property_key(host, budget, heap, left).await?;
        let present = heap.lookup(host, budget, object, key)?.is_some();
        return Ok(BuiltinStep::Return(Value::Boolean(present)));
    }
    if matches!(op, BinaryOp::StrictEqual | BinaryOp::StrictNotEqual) {
        return Ok(BuiltinStep::Return(operators::binary(op, left, right)?));
    }
    let loose = matches!(op, BinaryOp::Equal | BinaryOp::NotEqual);
    if loose
        && (discriminant(&left) == discriminant(&right)
            || matches!(left, Value::Null | Value::Undefined)
            || matches!(right, Value::Null | Value::Undefined))
    {
        return Ok(BuiltinStep::Return(operators::binary(op, left, right)?));
    }
    // TODO(anp) Resume ToPrimitive left-to-right in VM frames. Neither
    // operand's primitive type can be inferred from an object wrapper.
    if matches!(left, Value::Object(_)) || matches!(right, Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
        if loose {
            return Ok(BuiltinStep::Return(Value::Boolean(
                op == BinaryOp::NotEqual,
            )));
        }
        return Ok(TYPE_ERROR);
    }
    if op == BinaryOp::Add
        && (matches!(left, Value::String(_)) || matches!(right, Value::String(_)))
    {
        return concatenate(host, budget, heap, left, right).await;
    }
    let relational = matches!(
        op,
        BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual
    );
    if relational && let (Value::String(a), Value::String(b)) = (left, right) {
        let order = compare_strings(host, budget, heap.string(a)?, heap.string(b)?)?;
        let result = match order {
            Ordering::Less => matches!(op, BinaryOp::Less | BinaryOp::LessEqual),
            Ordering::Equal => matches!(op, BinaryOp::LessEqual | BinaryOp::GreaterEqual),
            Ordering::Greater => matches!(op, BinaryOp::Greater | BinaryOp::GreaterEqual),
        };
        return Ok(BuiltinStep::Return(Value::Boolean(result)));
    }
    let left_big = matches!(left, Value::BigInt(_));
    let right_big = matches!(right, Value::BigInt(_));
    if left_big || right_big {
        if !relational && !loose && left_big != right_big {
            return Ok(TYPE_ERROR);
        }
        // TODO(anp) Use the instance's BigInt store for exact comparisons
        // and arithmetic without a lossy Number conversion.
        return Err(Fault::Unsupported);
    }
    let left = to_number(host, budget, heap, left)?.ok_or(Fault::InvalidState)?;
    let right = to_number(host, budget, heap, right)?.ok_or(Fault::InvalidState)?;
    let result = operators::binary(op, Value::Number(left), Value::Number(right))?;
    Ok(BuiltinStep::Return(result))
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
    budget.charge(host, Resource::Fuel, 2)?;
    let a = Text::new(left)?.ok_or(Fault::InvalidState)?;
    let b = Text::new(right)?.ok_or(Fault::InvalidState)?;
    let strings = heap.strings()?;
    let len = a
        .units(strings)?
        .len()
        .checked_add(b.units(strings)?.len())
        .ok_or(Fault::Overflow)?;
    heap.reserve(host, budget, 1, len).await?;
    let id = heap.create_string(host, budget, len, |strings, mut tail, budget| {
        for text in [&a, &b] {
            for part in text.units(strings)?.chunks(256) {
                budget.charge(host, Resource::Fuel, part.len())?;
                let (dest, rest) = tail
                    .split_at_mut_checked(part.len())
                    .ok_or(Fault::Capacity)?;
                dest.copy_from_slice(part);
                tail = rest;
            }
        }
        if !tail.is_empty() {
            return Err(Fault::InvalidState);
        }
        Ok(len)
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}

fn compare_strings<H>(
    host: &H,
    budget: &mut Budget,
    left: &[u16],
    right: &[u16],
) -> Result<Ordering, Fault<H::Error>>
where
    H: HeapHost,
{
    for (a, b) in left.iter().zip(right) {
        budget.charge(host, Resource::Fuel, 1)?;
        if a != b {
            return Ok(a.cmp(b));
        }
    }
    Ok(left.len().cmp(&right.len()))
}
