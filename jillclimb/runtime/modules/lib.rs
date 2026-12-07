//! Instantiate source-text module environments before running their code.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bytecode::{Declaration, Goal, ModuleEntry, ModuleEntryId, Program};
use jillclimb_cursor::Cursor;
use jillclimb_environment::{BindingKind, EnvironmentHost, EnvironmentId, Environments};
use jillclimb_functions::Closure;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_lexical::intern_name;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::Value;

/// All references belong to one realm. The shared program stores none of them.
#[derive(Clone, Copy)]
pub struct Instance {
    code: CodeId,
    scope: EnvironmentId,
}

impl Instance {
    /// Allocate local cells and initialize functions and var declarations.
    /// A module binds its own undefined this, including for captured arrows.
    pub async fn instantiate<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        environments: &mut Environments<H>,
        programs: &Programs<H>,
        code: CodeId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost + ProgramHost,
    {
        let program = &programs.borrowed(code)?;
        let count = program.sections().module_entries;
        let mut slots = 1_usize;
        for index in 0..count {
            budget.charge(host, Resource::Fuel, 1)?;
            if matches!(
                program.module_entry(ModuleEntryId(index)),
                Some(ModuleEntry::Binding { .. } | ModuleEntry::Function { .. })
            ) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        pin!(environments.reserve(host, budget, slots)).await?;
        let scope = environments.nest_module(host, budget)?;
        let mut batch = environments.declarations(scope)?;
        for index in 0..count {
            budget.charge(host, Resource::Fuel, 1)?;
            let entry = program
                .module_entry(ModuleEntryId(index))
                .ok_or(Fault::InvalidState)?;
            if let ModuleEntry::Binding { name, kind } = entry {
                let id = pin!(intern_name(host, budget, heap, program, name)).await?;
                let var = kind == Declaration::Var;
                let mode = if kind == Declaration::Const {
                    BindingKind::Immutable
                } else if var || kind == Declaration::Let {
                    BindingKind::Mutable
                } else {
                    return Err(Fault::InvalidState);
                };
                let cell = batch.create(host, budget, id, mode, var.then_some(Value::Undefined))?;
                if cell.is_none() && !var {
                    return Err(Fault::InvalidState);
                }
            } else if let ModuleEntry::Function { name, function } = entry {
                let id = pin!(intern_name(host, budget, heap, program, name)).await?;
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let display = if let Some(name) = meta.name {
                    Some(pin!(intern_name(host, budget, heap, program, name)).await?)
                } else {
                    None
                };
                let closure = Closure {
                    code,
                    function,
                    environment: scope,
                };
                let object = pin!(closure.create(host, budget, heap, meta, display)).await?;
                batch
                    .create(
                        host,
                        budget,
                        id,
                        BindingKind::Mutable,
                        Some(Value::Object(object)),
                    )?
                    .ok_or(Fault::InvalidState)?;
            }
        }
        budget.check(host)?;
        batch.commit(host, budget)?;
        Ok(Self { code, scope })
    }

    pub const fn code(self) -> CodeId {
        self.code
    }

    pub const fn scope(self) -> EnvironmentId {
        self.scope
    }

    pub const fn cursor(self) -> Cursor {
        Cursor {
            code: Some(self.code),
            current: self.scope,
            base: self.scope,
            variable_scope: self.scope,
            ..Cursor::script()
        }
    }
}

/// The default `HostGetImportMetaProperties` and `HostFinalizeImportMeta`
/// supply no properties or authority. Nested calls share this identity.
pub async fn import_meta<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &mut Programs<H>,
    code: CodeId,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    let slot = programs.import_meta(code)?;
    budget.check(host)?;
    if let Some(id) = *slot {
        return Ok(Value::Object(id));
    }
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, None)?;
    *slot = Some(object);
    Ok(Value::Object(object))
}

/// The guest can change the object's original null prototype, properties
/// and extensibility. Its ordinary kind and creation after bootstrap persist.
pub fn check_meta<H, R>(
    input: &mut Decoder<'_, H, R>,
    programs: &Programs<H>,
    heap: Option<&Heap<H>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost,
    R: Reader,
{
    let mut roots = None;
    programs.check_meta(input, |input, meta| {
        let heap = heap.ok_or(SnapshotError::Invalid)?;
        let last = if let Some(last) = roots {
            last
        } else {
            let mut last = 0;
            for &name in Intrinsic::ALL {
                input.work(1)?;
                last = last.max(heap.intrinsic(name)?.index());
            }
            roots = Some(last);
            last
        };
        if meta.index() <= last
            || !matches!(
                heap.kind(meta).map_err(SnapshotError::link)?,
                ObjectKind::Ordinary
            )
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    })
}

/// Absence of an explicit loader denies all module requests, including
/// side-effect-only imports and re-exports.
pub fn standalone<H>(
    host: &H,
    budget: &mut Budget,
    program: &Program<&[u8]>,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    for index in 0..program.sections().module_entries {
        budget.charge(host, Resource::Fuel, 1)?;
        if let ModuleEntry::Request { .. } = program
            .module_entry(ModuleEntryId(index))
            .ok_or(Fault::InvalidState)?
        {
            return Err(Fault::MissingCapability(Capability::ModuleLoader));
        }
    }
    Ok(())
}

/// Account for both the supplied code and its retained copy during loading.
pub async fn retain<H>(
    host: &H,
    budget: &mut Budget,
    programs: &mut Programs<H>,
    program: &Program<&[u8]>,
) -> Result<CodeId, Fault<H::Error>>
where
    H: ProgramHost,
{
    if program.options().goal != Goal::Module {
        return Err(Fault::InvalidState);
    }
    let mut input = budget.reserve(host, Resource::MemoryBytes, program.byte_len())?;
    pin!(programs.retain(host, &mut input, program)).await
}
