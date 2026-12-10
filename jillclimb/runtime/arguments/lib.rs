//! ECMA-262 §10.4.4 arguments objects and their parameter maps.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{
    Constant, Declaration, Function, FunctionId, FunctionKind, Instruction, Program, Target,
};
use jillclimb_environment::{EnvironmentAccess, EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_lexical::Bindings;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
    H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    B: AsRef<[u8]>,
{
    let host = bindings.host;
    bindings.budget.check(host)?;
    let meta = program.function(function).ok_or(Fault::InvalidState)?;
    if bindings.env.is_global(bindings.scope)?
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
        let scope = bindings.scope;
        bindings
            .env
            .map_arguments(host, bindings.budget, scope, |budget, name| {
                let Some(index) = formal(program, meta, batch.string(name)?, || {
                    budget.charge(host, Resource::Fuel, 1)
                })?
                else {
                    return Ok(None);
                };
                if index >= count {
                    return Ok(None);
                }
                let key = batch
                    .find_index(host, budget, index)?
                    .ok_or(Fault::InvalidState)?;
                Ok(Some(batch.map_parameter(
                    host,
                    budget,
                    object,
                    key,
                    scope.index(),
                )?))
            })?;
    } else {
        bindings.budget.check(host)?;
    }
    batch.commit();
    Ok(object)
}

/// Resolve aliases against the verified prologue of the original invocation.
/// All links already name distinct cells, so equal counts also exclude orphans.
pub fn check_snapshot<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    environments: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    programs: &Programs<H>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost,
    R: Reader,
{
    if environments.parameter_count() != heap.parameter_count() {
        return Err(SnapshotError::Invalid);
    }
    environments.check_parameters(input, |input, binding, owner| {
        let site = heap
            .parameter_site(binding.id)
            .map_err(SnapshotError::link)?;
        if site.scope != binding.scope.index()
            || binding.callee.index() >= site.owner.index()
            || heap.realm_of(binding.callee).map_err(SnapshotError::link)?
                != heap.realm_of(site.owner).map_err(SnapshotError::link)?
            || owner.is_some_and(|id| id != site.owner)
        {
            return Err(SnapshotError::Invalid);
        }
        let ObjectKind::Function {
            program, function, ..
        } = heap.kind(binding.callee).map_err(SnapshotError::link)?
        else {
            return Err(SnapshotError::Invalid);
        };
        let code = programs
            .borrowed(CodeId(program))
            .map_err(SnapshotError::link)?;
        let function = FunctionId(function);
        let meta = code.function(function).ok_or(SnapshotError::Invalid)?;
        if owner.is_none() {
            // Verifying bytecode guarantees at most one arguments instruction
            // in a function and the required declarations before a mapped one.
            let bounds = code.bounds(Some(function)).ok_or(SnapshotError::Invalid)?;
            let mut mapped = false;
            for pc in bounds.start.0..bounds.end.0 {
                input.check()?;
                if let Some(Instruction::Arguments { mapped: active, .. }) =
                    code.instruction(Target(pc))
                {
                    mapped = active;
                    break;
                }
            }
            if !mapped {
                return Err(SnapshotError::Invalid);
            }
        }
        let name = heap.string(binding.name).map_err(SnapshotError::link)?;
        if formal(&code, meta, name, || input.check())? != Some(site.index) {
            return Err(SnapshotError::Invalid);
        }
        Ok(site.owner)
    })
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
fn formal<B, E, F>(
    program: &Program<B>,
    function: Function,
    name: &[u16],
    mut work: impl FnMut() -> Result<(), F>,
) -> Result<Option<u32>, F>
where
    B: AsRef<[u8]>,
    F: From<Fault<E>>,
{
    let mut pc = function.entry;
    for index in (0..function.length).rev() {
        work()?;
        let Some(Instruction::Declare {
            name: key,
            kind: Declaration::Var,
        }) = program.instruction(pc)
        else {
            return Err(Fault::InvalidState.into());
        };
        pc.0 = pc.0.checked_add(1).ok_or(Fault::Overflow)?;
        let Some(Constant::String(text)) = program.constant(key) else {
            return Err(Fault::InvalidState.into());
        };
        let units = program.text(text).ok_or(Fault::InvalidState)?;
        if units.len() != name.len() {
            continue;
        }
        let mut equal = true;
        for (a, &b) in units.zip(name) {
            work()?;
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
