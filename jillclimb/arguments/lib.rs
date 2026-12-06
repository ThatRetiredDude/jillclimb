//! ECMA-262 §10.4.4 arguments objects and their parameter maps.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{Constant, Declaration, Function, FunctionId, FunctionKind, Instruction, Program};
use environment::{EnvironmentHost, EnvironmentId};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use lexical::Bindings;
use policy::{Budget, Fault, Host, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

/// Create arguments in the function's own parameter environment. A mapped
/// prologue declares all simple formal names in reverse order, duplicates
/// included. Strict and non-simple parameter lists create ordinary indices.
pub async fn create<H, B>(
    bindings: &mut Bindings<'_, H>,
    program: &Program<B>,
    function: FunctionId,
    callee: ObjectId,
    values: &[Value],
    mapped: bool,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + EnvironmentHost,
    B: AsRef<[u8]>,
{
    let host = bindings.host;
    bindings.budget.check(host)?;
    let meta = program.function(function).ok_or(Fault::InvalidState)?;
    if bindings.scope == EnvironmentId::GLOBAL
        || matches!(meta.kind, FunctionKind::Arrow | FunctionKind::AsyncArrow)
        || mapped && meta.strict
        || !matches!(bindings.heap.kind(callee)?, ObjectKind::Function { function: id, .. } if id == function.0)
    {
        return Err(Fault::InvalidState);
    }

    let count = u32::try_from(values.len()).map_err(|_| Fault::Overflow)?;
    let mapped_count = if mapped { meta.length.min(count) } else { 0 };
    let cells = usize::try_from(mapped_count).map_err(|_| Fault::Overflow)?;
    // Single digits use static strings. Other index names use at most ten
    // units. Include three attributes, their two string keys and the object.
    let names = values.len().saturating_sub(10);
    let slots = values
        .len()
        .checked_add(names)
        .and_then(|n| n.checked_add(cells))
        .and_then(|n| n.checked_add(6))
        .ok_or(Fault::Overflow)?;
    let units = names
        .checked_mul(10)
        .and_then(|n| n.checked_add(12))
        .ok_or(Fault::Overflow)?;
    pin!(bindings.heap.reserve(host, bindings.budget, slots, units)).await?;
    let mut batch = bindings.heap.batch();
    let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = batch.create_object(
        host,
        bindings.budget,
        ObjectKind::Arguments { mapped },
        Some(prototype),
    )?;
    for (index, &value) in (0..count).zip(values) {
        let key = PropertyKey::String(batch.intern_index(host, bindings.budget, index)?);
        if !batch.define(
            host,
            bindings.budget,
            object,
            key,
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    let target = mapped.then_some(callee);
    attributes(host, bindings.budget, &mut batch, object, count, target)?;

    if mapped {
        // Link one mutable binding per distinct name. Both stores roll back
        // together. After the environment commits there are no host calls.
        bindings
            .env
            .map_arguments(host, bindings.budget, bindings.scope, |budget, name| {
                let Some(index) = formal(host, budget, program, meta, batch.string(name)?)? else {
                    return Ok(None);
                };
                if index >= count {
                    return Ok(None);
                }
                let key = batch
                    .find_index(host, budget, index)?
                    .ok_or(Fault::InvalidState)?;
                Ok(Some(batch.map_parameter(host, budget, object, key)?))
            })?;
    } else {
        bindings.budget.check(host)?;
    }
    batch.commit();
    Ok(object)
}

fn attributes<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    count: u32,
    callee: Option<ObjectId>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let data = |value| Descriptor {
        enumerable: false,
        ..Descriptor::data(value)
    };
    let length = heap.intern_str(host, budget, "length")?;
    let name = heap.intern_str(host, budget, "callee")?;
    let iterator = heap.well_known(WellKnownSymbol::Iterator)?;
    let values = heap.intrinsic(Intrinsic::ArrayValues)?;
    let callee = if let Some(id) = callee {
        data(Value::Object(id))
    } else {
        let thrower = heap.intrinsic(Intrinsic::ThrowTypeError)?;
        Descriptor {
            enumerable: false,
            configurable: false,
            kind: Kind::Accessor {
                get: Some(thrower),
                set: Some(thrower),
            },
        }
    };
    for (key, descriptor) in [
        (
            PropertyKey::String(length),
            data(Value::Number(f64::from(count))),
        ),
        (PropertyKey::Symbol(iterator), data(Value::Object(values))),
        (PropertyKey::String(name), callee),
    ] {
        if !heap.define(host, budget, object, key, descriptor.into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(())
}

/// The last occurrence shadows earlier occurrences even if the caller
/// omitted the corresponding argument. Compare decoded names across pool IDs.
fn formal<H, B>(
    host: &H,
    budget: &mut Budget,
    program: &Program<B>,
    function: Function,
    name: &[u16],
) -> Result<Option<u32>, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let mut pc = function.entry;
    for index in (0..function.length).rev() {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(Instruction::Declare {
            name: key,
            kind: Declaration::Var,
        }) = program.instruction(pc)
        else {
            return Err(Fault::InvalidState);
        };
        pc.0 = pc.0.checked_add(1).ok_or(Fault::Overflow)?;
        let Some(Constant::String(text)) = program.constant(key) else {
            return Err(Fault::InvalidState);
        };
        let units = program.text(text).ok_or(Fault::InvalidState)?;
        if units.len() != name.len() {
            continue;
        }
        let mut equal = true;
        for (a, &b) in units.zip(name) {
            budget.charge(host, Resource::Fuel, 1)?;
            if a != b {
                equal = false;
                break;
            }
        }
        if equal {
            return Ok(Some(index));
        }
    }
    Ok(None)
}
