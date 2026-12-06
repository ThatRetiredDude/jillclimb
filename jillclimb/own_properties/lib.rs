//! Collect ordered own properties for Object and Reflect.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_like::{array_from_list, list_capacity};
use call::{BuiltinStep, ErrorKind};
use descriptor_value::from_descriptor;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use property::{Descriptor, Kind};
use to_object::to_object_in;
use value::{PropertyKey, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Properties {
    AllKeys,
    Names,
    Symbols,
    Keys,
    Entries,
    Values,
    Descriptors,
}

impl Properties {
    const fn includes(self, key: PropertyKey, enumerable: bool) -> bool {
        match self {
            Self::AllKeys | Self::Descriptors => true,
            Self::Names => matches!(key, PropertyKey::String(_)),
            Self::Symbols => matches!(key, PropertyKey::Symbol(_)),
            Self::Keys | Self::Entries | Self::Values => {
                enumerable && matches!(key, PropertyKey::String(_))
            }
        }
    }

    fn capacity(
        self,
        count: usize,
        virtual_keys: usize,
        box_target: bool,
    ) -> Option<(usize, usize)> {
        let (mut slots, mut units) = if self == Self::Descriptors {
            // One result object with a data property per complete descriptor.
            let slots = count.checked_mul(descriptor_value::SLOTS.checked_add(1)?)?;
            (
                slots.checked_add(1)?,
                count.checked_mul(descriptor_value::UNITS)?,
            )
        } else {
            list_capacity(count)?
        };
        if self == Self::Entries {
            let (pair_slots, pair_units) = list_capacity(2)?;
            slots = slots.checked_add(count.checked_mul(pair_slots)?)?;
            units = units.checked_add(count.checked_mul(pair_units)?)?;
        }
        // A virtual key is "length" or a decimal index up to ten units long.
        slots = slots
            .checked_add(virtual_keys)?
            .checked_add(usize::from(box_target))?;
        units = units.checked_add(virtual_keys.checked_mul(10)?)?;
        Some((slots, units))
    }
}

/// Reserve once, then build a private result without invoking guest code.
/// Reflect must require an object before calling with `AllKeys`.
pub async fn own_properties<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    selection: Properties,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(target)?;
    if matches!(target, Value::Undefined | Value::Null) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let (count, virtual_keys) = if let Value::Object(id) = target {
        let count = heap.own_key_count(host, budget, id)?;
        let kind = heap.kind(id)?;
        let virtual_keys = if let ObjectKind::String(text) = kind {
            heap.string(text)?
                .len()
                .checked_add(1)
                .ok_or(Fault::Overflow)?
        } else {
            usize::from(matches!(kind, ObjectKind::Array { .. }))
        };
        (count, virtual_keys)
    } else if let Value::String(text) = target {
        let count = heap
            .string(text)?
            .len()
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        (count, count)
    } else {
        (0, 0)
    };
    let (slots, units) = selection
        .capacity(count, virtual_keys, !matches!(target, Value::Object(_)))
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let object = to_object_in(host, budget, &mut batch, target)?.ok_or(Fault::InvalidState)?;
    let result = if selection == Properties::Descriptors {
        let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
        batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?
    } else {
        array_from_list(host, budget, &mut batch, &[])?
    };
    let mut cursor = batch.own_keys(host, budget, object)?;
    let mut index = 0u32;
    while let Some(key) = cursor.next(host, budget, &mut batch)? {
        let descriptor = batch
            .own(host, budget, object, key)?
            .ok_or(Fault::InvalidState)?;
        if !selection.includes(key, descriptor.enumerable) {
            continue;
        }
        let item = materialize(host, budget, &mut batch, selection, key, descriptor)?;
        let output_key = if selection == Properties::Descriptors {
            key
        } else {
            let name = batch.intern_index(host, budget, index)?;
            index = index.checked_add(1).ok_or(Fault::Overflow)?;
            PropertyKey::String(name)
        };
        if !batch.define(
            host,
            budget,
            result,
            output_key,
            Descriptor::data(item).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(result)))
}

fn materialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selection: Properties,
    key: PropertyKey,
    descriptor: Descriptor,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = match key {
        PropertyKey::String(id) => Value::String(id),
        PropertyKey::Symbol(id) => Value::Symbol(id),
    };
    match selection {
        Properties::Keys | Properties::AllKeys | Properties::Names | Properties::Symbols => {
            Ok(name)
        }
        Properties::Descriptors => Ok(Value::Object(from_descriptor(
            host, budget, heap, descriptor,
        )?)),
        Properties::Entries | Properties::Values => {
            let value = match descriptor.kind {
                Kind::Data { value, .. } => value,
                Kind::Accessor { get: None, .. } => Value::Undefined,
                // TODO(anp) snapshot own keys before effects, then resume after the
                // getter and re-read the remaining descriptors in order.
                Kind::Accessor { get: Some(_), .. } => return Err(Fault::Unsupported),
            };
            if selection == Properties::Entries {
                Ok(Value::Object(array_from_list(
                    host,
                    budget,
                    heap,
                    &[name, value],
                )?))
            } else {
                Ok(value)
            }
        }
    }
}
