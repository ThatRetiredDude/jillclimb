//! ECMAScript array iteration over live array-like objects.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{ArrayIteration, Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Intrinsic};
use length::Length;
use policy::{Budget, Fault, Resource};
use value::Value;

/// The Array dispatcher routes keys, values, entries and iterator next here.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    if method == ArrayMethod::Next {
        return next(host, budget, heap, call.receiver).await;
    }
    let kind = if method == ArrayMethod::Values {
        ArrayIteration::Value
    } else if method == ArrayMethod::Keys {
        ArrayIteration::Key
    } else if method == ArrayMethod::Entries {
        ArrayIteration::Entry
    } else {
        return Err(Fault::InvalidState);
    };

    // Create a primitive wrapper and its iterator in one transaction.
    heap.check_value(call.receiver)?;
    let prototype = heap.intrinsic(Intrinsic::ArrayIteratorPrototype)?;
    let slots = if matches!(call.receiver, Value::Object(_)) {
        1
    } else {
        2
    };
    heap.reserve(host, budget, slots, 0).await?;
    let mut batch = heap.batch();
    let array = to_object::to_object_in(host, budget, &mut batch, call.receiver)?
        .ok_or(Fault::InvalidState)?;
    let iterator = batch.create_object(
        host,
        budget,
        ObjectKind::ArrayIterator {
            array: Some(array),
            index: 0,
            kind,
        },
        Some(prototype),
    )?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(iterator)))
}

async fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(iterator) = receiver else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let ObjectKind::ArrayIterator {
        mut array,
        mut index,
        kind,
    } = heap.kind(iterator)?
    else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };

    let position = Length::new(index).ok_or(Fault::InvalidState)?;
    let mut value = Value::Undefined;
    if let Some(target) = array {
        // TODO(anp) validate typed array bounds when typed arrays have heap slots.
        let Some(length) = array_like::length_of(host, budget, heap, target).await? else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        if index >= length.get() {
            array = None;
        } else {
            index = index.checked_add(1).ok_or(Fault::Overflow)?;
            value = if kind == ArrayIteration::Key {
                Value::Number(position.number())
            } else {
                // TODO(anp) publish the advanced index before invoking a
                // guest getter when property access can resume in the VM.
                array_like::element(host, budget, heap, target, position.get())
                    .await?
                    .unwrap_or(Value::Undefined)
            };
        }
    }

    let entry = kind == ArrayIteration::Entry && array.is_some();
    let (slots, units) = if entry {
        array_like::list_capacity(2).ok_or(Fault::Overflow)?
    } else {
        (0, 0)
    };
    heap.reserve(
        host,
        budget,
        slots
            .checked_add(iterator_result::SLOTS)
            .ok_or(Fault::Overflow)?,
        units
            .checked_add(iterator_result::UNITS)
            .ok_or(Fault::Overflow)?,
    )
    .await?;
    let mut batch = heap.batch();
    if entry {
        value = Value::Object(array_like::array_from_list(
            host,
            budget,
            &mut batch,
            &[Value::Number(position.number()), value],
        )?);
    }
    let result = iterator_result::create(host, budget, &mut batch, value, array.is_none())?;
    batch.commit_kind(
        host,
        budget,
        iterator,
        ObjectKind::ArrayIterator { array, index, kind },
    )?;
    Ok(BuiltinStep::Return(Value::Object(result)))
}
