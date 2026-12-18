//! Instantiate source-text module environments before running their code.

#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{
    Declaration, Goal, Instruction, ModuleEntry, ModuleEntryId, Program, Target,
};
use jillclimb_cursor::Cursor;
use jillclimb_environment::{
    BindingKind, EnvironmentAccess, EnvironmentId, Environments, ModuleBinding,
};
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
    has_tla: bool,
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
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
    {
        let program = &programs.borrowed(code)?;
        if program.options().goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        let has_tla = has_top_level_await(
            program,
            || budget.charge(host, Resource::Fuel, 1),
            || Fault::InvalidState,
        )?;
        let count = program.sections().module_entries;
        let mut slots = 1_usize;
        for index in 0..count {
            budget.charge_fuel(host, 1).await?;
            if matches!(
                program.module_entry(ModuleEntryId(index)),
                Some(ModuleEntry::Binding { .. } | ModuleEntry::Function { .. })
            ) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        pin!(environments.reserve(host, budget, slots)).await?;
        let scope = environments.nest_module(host, budget, code.0)?;
        let mut batch = environments.declarations(scope)?;
        for index in 0..count {
            budget.charge_fuel(host, 1).await?;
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
        Ok(Self {
            code,
            scope,
            has_tla,
        })
    }

    /// Reopen the original module environment without instantiating its
    /// declarations again. Used only after matching the retained image.
    pub fn existing<H>(
        host: &H,
        budget: &mut Budget,
        env: &Environments<H>,
        programs: &Programs<H>,
        code: CodeId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: ProgramHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let (scope, _) = env.module_scope(code.0, || budget.charge(host, Resource::Fuel, 1))?;
        let has_tla = has_top_level_await(
            &programs.module(code)?.program,
            || budget.charge(host, Resource::Fuel, 1),
            || Fault::InvalidState,
        )?;
        Ok(Self {
            code,
            scope,
            has_tla,
        })
    }

    pub const fn code(self) -> CodeId {
        self.code
    }

    pub const fn scope(self) -> EnvironmentId {
        self.scope
    }

    pub const fn has_tla(self) -> bool {
        self.has_tla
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
                input.check()?;
                last = last.max(heap.intrinsic(name)?.index());
            }
            roots = Some(last);
            last
        };
        if meta.index() <= last
            || heap.realm_of(meta).map_err(SnapshotError::link)?
                != jillclimb_value::RealmId::PRIMARY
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

/// Check the guest links of evaluated dynamic loads after all stores have
/// been staged. Namespace identity belongs to exactly one retained module.
pub fn check_loads<H, R>(
    input: &mut Decoder<'_, H, R>,
    programs: &Programs<H>,
    heap: Option<&Heap<H>>,
    valid_value: impl Fn(Value) -> Result<bool, Fault<H::Error>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost,
    R: Reader,
{
    programs.check_loads(input, |specifier, load| {
        let heap = heap.ok_or(Fault::InvalidState)?;
        if let Some(specifier) = specifier {
            heap.string(specifier)?;
        }
        match load.result {
            Ok(id) => Ok(matches!(
                heap.kind(id)?,
                ObjectKind::ModuleNamespace { program, .. } if program == load.code.0
            )),
            Err(reason) => valid_value(reason),
        }
    })
}

/// An async dynamic root keeps its evaluation Promise after fulfillment
/// or rejection. A failed dependency may bypass an unstarted static root.
pub fn check_evaluation<H, R>(
    input: &mut Decoder<'_, H, R>,
    programs: &Programs<H>,
    binding: ModuleBinding,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: ProgramHost,
    R: Reader,
{
    let module = programs
        .module(CodeId(binding.program()))
        .map_err(SnapshotError::link)?;
    // This path is for modules with no retained graph. An import that
    // can return a cached namespace must not lose its dependency grants.
    if module.result.is_some() {
        for row in 0..module.program.sections().module_entries {
            input.check()?;
            if matches!(
                module.program.module_entry(ModuleEntryId(row)),
                Some(ModuleEntry::Request { .. })
            ) {
                return Err(input.missing_import_graph());
            }
        }
    }
    let started = binding.evaluation().is_some();
    let valid = match module.result {
        Some(Err(_)) => !started,
        None if !started => true,
        Some(Ok(_)) | None => {
            started
                == has_top_level_await(
                    &module.program,
                    || input.check(),
                    || SnapshotError::link(Fault::InvalidState),
                )?
        }
    };
    SnapshotError::require_link(Ok(valid))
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
    pin!(budget.memory(host, program.byte_len()))
        .await
        .map_err(jillclimb_policy::Stop::fault)?;
    let mut input = budget.reserve(host, Resource::MemoryBytes, program.byte_len())?;
    pin!(programs.retain(host, &mut input, program)).await
}

/// `[[HasTLA]]` includes unreachable instructions in the top-level body.
/// Await instructions in the separate regions of nested functions do not count.
pub fn has_top_level_await<E>(
    program: &Program<&[u8]>,
    mut step: impl FnMut() -> Result<(), E>,
    invalid: impl Fn() -> E,
) -> Result<bool, E> {
    let top = program.bounds(None).ok_or_else(&invalid)?;
    for pc in top.start.0..top.end.0 {
        step()?;
        if let Instruction::Await { .. } = program.instruction(Target(pc)).ok_or_else(&invalid)? {
            return Ok(true);
        }
    }
    Ok(false)
}
