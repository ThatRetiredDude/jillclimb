//! Authority and realm-local identity for queued dynamic module requests.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{Constant, Goal, ModuleEntry, ModuleEntryId, Program};
use jillclimb_call::ErrorKind;
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_import_permission::ImportHost;
use jillclimb_jobs::{Import, Job, JobHost, Jobs};
use jillclimb_module_graph::{
    DynamicRequest, LinkError, ModuleKey, ModuleLoader, ModuleResolution, module_specifier,
};
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_programs::{CodeId, Load, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, RealmId, Value};

/// Only a fresh load needs a graph. A module evaluation that threw is
/// already complete and must keep its original exception on reuse.
pub enum Dispatch<M> {
    Load(M),
    Cached(Load),
    Reject(ErrorKind),
}

/// The module scope owns the evaluation promise for an asynchronous
/// graph, even if evaluation has already fulfilled or rejected.
#[derive(Clone, Copy)]
pub struct ModuleResult {
    pub namespace: ObjectId,
    pub evaluation: Option<ObjectId>,
}

/// Executable code and the resolved edges for this live instance.
pub struct Registry<'a, H>
where
    H: ProgramHost + ModuleStateHost,
{
    pub programs: &'a Programs<H>,
    pub modules: &'a Modules<H>,
}

/// Inspect only the head of the FIFO. A loader grant is scoped to the
/// primary realm, even if other ready jobs belong to secondary realms.
pub fn pending<H>(jobs: &Jobs<H>, imports: bool) -> Result<Option<Import>, Fault<H::Error>>
where
    H: JobHost,
{
    let Some(queued) = jobs.peek()? else {
        return Ok(None);
    };
    let Job::Import(import) = queued.job else {
        return Ok(None);
    };
    if queued.context.realm != RealmId::PRIMARY {
        return Err(Fault::InvalidState);
    }
    // A restored FIFO can contain a request from a more permissive host.
    if !imports {
        return Err(Fault::MissingCapability(Capability::ModuleLoader));
    }
    Ok(Some(import))
}

/// A restored load needs the current host's consent before a resolver can
/// see its guest-controlled specifier. Generated code supplies its origin.
pub fn request<'a, H>(
    programs: &'a Programs<H>,
    heap: &'a Heap<H>,
    import: Import,
) -> Result<DynamicRequest<'a>, Fault<H::Error>>
where
    H: HeapHost + ProgramHost + ImportHost,
{
    let id = CodeId(import.referrer);
    if heap.realm_of(import.promise)? != RealmId::PRIMARY || programs.source_of(id)? != Some(id) {
        return Err(Fault::InvalidState);
    }
    let mut request =
        DynamicRequest::new(programs.borrowed(id)?, heap.string(import.name.specifier)?);
    if let Some(id) = import.name.module_type {
        if !H::IMPORT_TYPE {
            return Err(Fault::MissingCapability(Capability::ModuleLoader));
        }
        request = request.with_type(heap.string(id)?);
    }
    jillclimb_module_graph::identify_referrer(&mut request, programs.source_identity(id)?);
    Ok(request)
}

/// Each operation requires a fresh loader grant, including memoized
/// imports. A registry key never outlives this operation.
pub async fn resolve<H, B, L>(
    host: &H,
    budget: &mut Budget,
    retained: Registry<'_, H>,
    heap: &Heap<H>,
    import: Import,
    registry: &[Program<B>],
    loader: &L,
) -> Result<Dispatch<ModuleKey>, Fault<H::Error>>
where
    H: HeapHost + ProgramHost + ImportHost + ModuleStateHost,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let Registry { modules, programs } = retained;
    let request = request(programs, heap, import)?;
    if request.module_type().is_some() && !L::STATIC_IMPORT_ATTRIBUTES.contains(&"type") {
        return Err(Fault::MissingCapability(Capability::ModuleLoader));
    }
    let matched = pin!(static_request(host, budget, &request)).await?;
    let expected = if let Some(row) = matched {
        // A private graph can drop its edges or retain a dependency
        // without a stable identity. No future grant can prove reuse
        // in either case. Reject the promise so later jobs can run.
        let Some(code) = modules.edge(host, budget, CodeId(import.referrer), row)? else {
            return Ok(Dispatch::Reject(ErrorKind::Type));
        };
        let Some(shared) = programs.shared(code)? else {
            return Ok(Dispatch::Reject(ErrorKind::Type));
        };
        Some(shared.identity)
    } else {
        None
    };
    let resolution = pin!(budget.host_call(host, || loader.resolve_dynamic(request))).await?;
    let key = match resolution {
        ModuleResolution::Denied => return Err(Fault::MissingCapability(Capability::ModuleLoader)),
        ModuleResolution::Rejected(kind) => return Ok(Dispatch::Reject(kind)),
        ModuleResolution::Module(key) => key,
    };
    let index = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
    let target = registry.get(index).ok_or(Fault::InvalidState)?;
    if target.options().goal != Goal::Module {
        return Err(Fault::InvalidState);
    }
    let identity = loader.identity(key);
    if expected.is_some() && identity != expected {
        return Err(Fault::InvalidState);
    }
    let load = if let Some(identity) = identity {
        let found = programs.matching_module(host, budget, identity, target)?;
        let Some(load) = found.and_then(|(code, shared)| shared.outcome(code)) else {
            return Ok(Dispatch::Load(key));
        };
        load
    } else {
        let Some(load) = programs.loaded(host, budget, CodeId(import.referrer), import.name)?
        else {
            return Ok(Dispatch::Load(key));
        };
        target.admit(host, budget)?;
        let current = target.borrowed().ok_or(Fault::Capacity)?;
        if !programs
            .borrowed(load.code)?
            .identical(host, budget, &current)?
        {
            return Err(Fault::InvalidState);
        }
        load
    };
    if !modules.has_dependencies(host, budget, load.code)? {
        return Ok(Dispatch::Cached(load));
    }
    let checked = pin!(jillclimb_module_graph::check_dependencies(
        host,
        budget,
        registry,
        loader,
        (key, load.code),
        programs,
        |budget, parent, row| modules
            .edge(host, budget, parent, row)?
            .ok_or(Fault::InvalidState)
    ))
    .await;
    budget.check(host)?;
    match checked {
        Ok(()) => Ok(Dispatch::Cached(load)),
        Err(LinkError::Guest(kind)) => Ok(Dispatch::Reject(kind)),
        Err(LinkError::Fault(error)) => Err(error),
    }
}

/// Match the whole static request, including its decoded attribute. The
/// resolver must grant the identity originally linked to this request.
async fn static_request<H>(
    host: &H,
    budget: &mut Budget,
    request: &DynamicRequest<'_>,
) -> Result<Option<u32>, Fault<H::Error>>
where
    H: Host,
{
    let source = request.referrer();
    for row in 0..source.sections().module_entries {
        budget.charge_fuel(host, 1).await?;
        let Some(name) = module_specifier(source, row) else {
            continue;
        };
        if !same_text(host, budget, name, request.specifier()).await? {
            continue;
        }
        let next = row.checked_add(1).ok_or(Fault::Overflow)?;
        if let Some(ModuleEntry::Attribute { key, value }) =
            source.module_entry(ModuleEntryId(next))
        {
            let Some(wanted) = request.module_type() else {
                continue;
            };
            let more = next.checked_add(1).ok_or(Fault::Overflow)?;
            if matches!(
                source.module_entry(ModuleEntryId(more)),
                Some(ModuleEntry::Attribute { .. })
            ) {
                continue;
            }
            let (Some(Constant::String(a)), Some(Constant::String(b))) =
                (source.constant(key), source.constant(value))
            else {
                return Err(Fault::InvalidState);
            };
            if !same_text(
                host,
                budget,
                source.text(a).ok_or(Fault::InvalidState)?,
                &b"type".map(u16::from),
            )
            .await?
                || !same_text(
                    host,
                    budget,
                    source.text(b).ok_or(Fault::InvalidState)?,
                    wanted,
                )
                .await?
            {
                continue;
            }
        } else if request.module_type().is_some() {
            continue;
        }
        return Ok(Some(row));
    }
    Ok(None)
}

async fn same_text<H>(
    host: &H,
    budget: &mut Budget,
    units: impl ExactSizeIterator<Item = u16>,
    expected: &[u16],
) -> Result<bool, Fault<H::Error>>
where
    H: Host,
{
    if units.len() != expected.len() {
        return Ok(false);
    }
    for (a, &b) in units.zip(expected) {
        budget.charge_fuel(host, 1).await?;
        if a != b {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Defer resolution until the evaluation reaction. In particular, read a
/// live `then` export only after jobs enqueued by the module have run.
pub async fn deliver<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    owner: ObjectId,
    result: Result<ModuleResult, Value>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    let waiting = if let Ok(ModuleResult {
        namespace,
        evaluation: Some(id),
    }) = result
    {
        let ObjectKind::Promise(source) = heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        Some((namespace, id, source))
    } else {
        None
    };
    if waiting.is_none_or(|(_, _, source)| source.result().is_some()) {
        budget.check_charge(host, Resource::Jobs, 1)?;
    }
    pin!(jobs.reserve(host, budget)).await?;
    let ObjectKind::Promise(mut promise) = heap.kind(owner)? else {
        return Err(Fault::InvalidState);
    };
    if let Some((namespace, id, mut source)) = waiting {
        jobs.await_import(host, budget, &mut promise, &mut source, namespace)?;
        heap.set_kind(id, ObjectKind::Promise(source))?;
    } else {
        jobs.imported(
            host,
            budget,
            &mut promise,
            result.map(|module| module.namespace),
        )?;
    }
    heap.set_kind(owner, ObjectKind::Promise(promise))
}

/// Job restore has verified each promise, specifier and result. After
/// restoring scopes, match every import to its retained source and every
/// namespace delivery to the exact module and its evaluation.
pub fn check_links<H, R>(
    input: &mut Decoder<'_, H, R>,
    programs: &Programs<H>,
    environments: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    modules: &jillclimb_module_state::Modules<H>,
    jobs: &Jobs<H>,
    heap: Option<&Heap<H>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost + JobHost + jillclimb_module_state::ModuleStateHost,
    R: Reader,
{
    jobs.check_snapshot(input, |input, job| {
        let (namespace, expected) = match job {
            Job::Import(import) => {
                let id = CodeId(import.referrer);
                return SnapshotError::require_link(
                    programs.source_of(id).map(|source| source == Some(id)),
                );
            }
            Job::Imported {
                result: Ok(namespace),
                ..
            } => (namespace, None),
            Job::ImportReaction(reaction) => (reaction.namespace, Some(reaction.evaluation)),
            Job::Imported { result: Err(_), .. } | Job::Reaction { .. } | Job::Thenable { .. } => {
                return Ok(());
            }
        };
        let heap = heap.ok_or(SnapshotError::Invalid)?;
        let ObjectKind::ModuleNamespace { program, .. } =
            heap.kind(namespace).map_err(SnapshotError::link)?
        else {
            return Err(SnapshotError::Invalid);
        };
        SnapshotError::require_link(programs.owns_namespace(CodeId(program), namespace))?;
        let code = modules.cycle(CodeId(program), || input.check())?;
        if environments.module_evaluation(code.0, || input.check())? != expected {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    })
}
