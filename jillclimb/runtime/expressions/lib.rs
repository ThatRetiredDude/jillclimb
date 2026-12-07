//! Guest unary and binary operators on already evaluated operands.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::{Text, ascii_string, compare_strings, to_boolean, to_number};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::Value;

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
    if matches!(op, BinaryOp::In | BinaryOp::InstanceOf) {
        // Both operators can call guest hooks on an object right operand.
        if matches!(right, Value::Object(_)) {
            return Err(Fault::Unsupported);
        }
        return Ok(TYPE_ERROR);
    }
    if let Some(result) = direct_equality(heap, op, left, right)? {
        return Ok(BuiltinStep::Return(Value::Boolean(result)));
    }
    let loose = matches!(op, BinaryOp::Equal | BinaryOp::NotEqual);
    // The resumable operand driver must first apply ToPrimitive.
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
        return pin!(concatenate(host, budget, heap, left, right)).await;
    }
    let relational = jillclimb_operators::relational(op);
    if relational && let (Value::String(a), Value::String(b)) = (left, right) {
        let order = compare_strings(host, budget, heap.string(a)?, heap.string(b)?)?;
        let result = jillclimb_operators::comparison(op, Some(order));
        return Ok(BuiltinStep::Return(Value::Boolean(result)));
    }
    let left_big = matches!(left, Value::BigInt(_));
    let right_big = matches!(right, Value::BigInt(_));
    if left_big || right_big {
        if !relational && !loose && left_big != right_big {
            // Even an allocation-free rejection must complete ToNumeric.
            let other = if left_big { right } else { left };
            to_number(host, budget, heap, other)?.ok_or(Fault::InvalidState)?;
            return Ok(TYPE_ERROR);
        }
        // The operand driver owns access to the integer store.
        return Err(Fault::Unsupported);
    }
    let left = to_number(host, budget, heap, left)?.ok_or(Fault::InvalidState)?;
    let right = to_number(host, budget, heap, right)?.ok_or(Fault::InvalidState)?;
    let result = jillclimb_operators::binary(op, Value::Number(left), Value::Number(right))?;
    Ok(BuiltinStep::Return(result))
}

/// Annex B `IsLooselyEqual` compares a web host object directly to null
/// and undefined. It must never request `ToPrimitive` for this pair.
pub fn direct_equality<H>(
    heap: &Heap<H>,
    op: BinaryOp,
    left: Value,
    right: Value,
) -> Result<Option<bool>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual)
        && let (Value::Object(id), Value::Undefined | Value::Null)
        | (Value::Undefined | Value::Null, Value::Object(id)) = (left, right)
    {
        let equal = heap.kind(id)?.is_html_dda();
        return Ok(Some(equal == (op == BinaryOp::Equal)));
    }
    Ok(jillclimb_operators::direct_equality(op, left, right))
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
    let first = a.units(strings)?.len();
    let second = b.units(strings)?.len();
    if first == 0 && matches!(right, Value::String(_)) {
        return Ok(BuiltinStep::Return(right));
    }
    if second == 0 && matches!(left, Value::String(_)) {
        return Ok(BuiltinStep::Return(left));
    }
    let (prefix, len) = if let Value::String(id) = left
        && strings.can_extend(id)
    {
        (Some(id), second)
    } else {
        (None, first.checked_add(second).ok_or(Fault::Overflow)?)
    };
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let id = heap.write_string(host, budget, prefix, len, |strings, mut tail, budget| {
        let parts: &[&Text] = if prefix.is_some() { &[&b] } else { &[&a, &b] };
        for text in parts {
            let source = text.units(strings)?;
            let (dest, rest) = tail
                .split_at_mut_checked(source.len())
                .ok_or(Fault::Capacity)?;
            jillclimb_heap::copy(host, budget, source, dest)?;
            tail = rest;
        }
        if !tail.is_empty() {
            return Err(Fault::InvalidState);
        }
        Ok(len)
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}
