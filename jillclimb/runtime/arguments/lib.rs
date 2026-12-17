//! ECMA-262 §10.4.4 arguments objects and their parameter maps.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{
    Constant, Declaration, Function, FunctionId, FunctionKind, Instruction, Program, Target, Text,
};
use jillclimb_environment::{EnvironmentAccess, EnvironmentArena, ParameterLink, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ParameterIndex};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_lexical::Bindings;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, ParameterId, PropertyKey, StringId, Value};

/// The verified Var prefix declares simple formals right to left. Its
/// first occurrence creates the binding; later duplicates reuse it. The
/// environment visits bindings in creation order, so a single cursor skips
/// duplicates even if the caller omitted the last occurrence's argument.
struct Formals {
    pc: Target,
    remaining: u32,
}

impl Formals {
    const fn new(function: Function) -> Self {
        Self {
            pc: function.entry,
            remaining: function.length,
        }
    }

    fn read<B, E>(&mut self, program: &Program<B>) -> Result<Option<(u32, Text)>, Fault<E>>
    where
        B: AsRef<[u8]>,
    {
        let Some(index) = self.remaining.checked_sub(1) else {
            return Ok(None);
        };
        let Some(Instruction::Declare {
            name: key,
            kind: Declaration::Var,
        }) = program.instruction(self.pc)
        else {
            return Err(Fault::InvalidState);
        };
        self.pc.0 = self.pc.0.checked_add(1).ok_or(Fault::Overflow)?;
        self.remaining = index;
        let Some(Constant::String(text)) = program.constant(key) else {
            return Err(Fault::InvalidState);
        };
        Ok(Some((index, text)))
    }

    async fn next<H, B>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        program: &Program<B>,
        name: &[u16],
    ) -> Result<Option<u32>, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        'formal: while let Some((index, text)) = self.read(program)? {
            budget.charge_fuel(host, 1).await?;
            let mut units = program.text(text).ok_or(Fault::InvalidState)?;
            if units.len() != name.len() {
                continue;
            }
            for chunk in name.chunks(256) {
                budget.charge_fuel(host, chunk.len()).await?;
                if !units.by_ref().take(chunk.len()).eq(chunk.iter().copied()) {
                    continue 'formal;
                }
            }
            return Ok(Some(index));
        }
        Ok(None)
    }
}

struct Linker<'a, H: HeapHost, B> {
    host: &'a H,
    heap: &'a mut Heap<H>,
    program: &'a Program<B>,
    formals: Formals,
    object: ObjectId,
    scope: u32,
    count: u32,
}

impl<H, B> ParameterLink<H::Error> for Linker<'_, H, B>
where
    H: HeapHost,
    B: AsRef<[u8]> + Sync,
{
    async fn link(
        &mut self,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<Option<ParameterId>, Fault<H::Error>> {
        let Some(index) = self
            .formals
            .next(self.host, budget, self.program, self.heap.string(name)?)
            .await?
        else {
            return Ok(None);
        };
        if index >= self.count {
            return Ok(None);
        }
        let key = self
            .heap
            .find_index(self.host, budget, index)?
            .ok_or(Fault::InvalidState)?;
        Ok(Some(self.heap.map_parameter(
            self.host,
            budget,
            self.object,
            key,
            self.scope,
        )?))
    }
}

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
    B: AsRef<[u8]> + Sync,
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
        bindings.budget.enter(host).await?;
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
        let linker = Linker {
            host,
            heap: &mut batch,
            program,
            formals: Formals::new(meta),
            object,
            scope: scope.index(),
            count,
        };
        bindings
            .env
            .map_arguments(host, bindings.budget, scope, linker)
            .await?;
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
    heap: &mut Heap<H>,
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
    if heap.parameter_count() == 0 {
        return Ok(());
    }
    let mut aliases = ParameterIndex::default();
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
        aliases.record(
            heap,
            input,
            [binding.name.index(), program, function],
            site.index,
            Some(binding.id),
        )?;
        Ok(site.owner)
    })?;

    // Check a function's prefix once even if many closures or invocations
    // share it. A missing claim must fail here, not retrigger another scan.
    for slot in 0..heap.slot_count()? {
        input.check()?;
        let Some((program, function)) = heap.pending_parameter(slot)? else {
            continue;
        };
        let code = programs
            .borrowed(CodeId(program))
            .map_err(SnapshotError::link)?;
        let bounds = code
            .bounds(Some(FunctionId(function)))
            .ok_or(SnapshotError::Invalid)?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(SnapshotError::Invalid)?;
        let mut formals = Formals::new(meta);
        while let Some((index, text)) = formals.read(&code).map_err(SnapshotError::link)? {
            input.check()?;
            let units = code.text(text).ok_or(SnapshotError::Invalid)?;
            let name = heap
                .strings()?
                .find_restored(units, &mut input.traversal())
                .map_err(Fault::widen)?
                .ok_or(SnapshotError::Invalid)?;
            aliases.record(heap, input, [name.index(), program, function], index, None)?;
        }
        let mut mapped = false;
        for pc in formals.pc.0..bounds.end.0 {
            input.check()?;
            if let Some(Instruction::Arguments { mapped: active, .. }) =
                code.instruction(Target(pc))
            {
                mapped = active;
                break;
            }
        }
        if !mapped || heap.pending_parameter(slot)?.is_some() {
            return Err(SnapshotError::Invalid);
        }
    }
    Ok(())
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
