//! Authority and realm-local identity for queued dynamic module requests.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::TopLevel;
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost, ImportDelivery, ObjectKind};
use jillclimb_import_permission::ImportAttributes;
use jillclimb_jobs::{Job, JobHost, Jobs};
use jillclimb_module_graph::{FreshRoot, LinkError, ModuleLoader};
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_module_state::{
    AuthorizedLoad, Dispatch, ModuleResult, Pending, pending, request,
};

/// Executable code and the resolved edges for this live instance.
pub struct Registry<'a, H>
where
    H: ProgramHost + ModuleStateHost,
{
    pub programs: &'a Programs<H>,
    pub modules: &'a Modules<H>,
}

/// Each operation requires a fresh loader grant, including memoized
/// imports. A registry key never outlives this operation.
pub async fn resolve<'a, 'op, H, B, L>(
    host: &H,
    budget: &mut Budget,
    retained: Registry<'a, H>,
    heap: &Heap<H>,
    pending: Pending<'_, H>,
    registry: &'op [TopLevel<B>],
    loader: &'op L,
) -> Result<Dispatch<'a, H, FreshRoot<'op, B, L>>, Fault<H::Error>>
where
    'op: 'a,
    H: HeapHost + ProgramHost + ImportAttributes + ModuleStateHost + JobHost,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let Registry { modules, programs } = retained;
    let edges = modules.retained_edges(programs, budget)?;
    match pin!(edges.authorize(host, budget, registry, loader, heap, pending)).await {
        Ok(dispatch) => Ok(dispatch),
        Err(LinkError::Guest(kind)) => Ok(Dispatch::Reject(kind)),
        Err(LinkError::Fault(error)) => Err(error),
    }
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
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    // Quota checks can stop a payer and reservation can grow an unrelated queue.
    heap.check_jobs(jobs, budget)?;
    let ready = match result {
        Ok(ModuleResult {
            evaluation: Some(id),
            ..
        }) => {
            let ObjectKind::Promise(source) = heap.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            source.result().is_some()
        }
        _ => true,
    };
    if ready {
        budget.check_charge(host, Resource::Jobs, 1)?;
    }
    pin!(jobs.reserve(host, budget)).await?;
    let delivery = match result {
        Ok(ModuleResult {
            namespace,
            evaluation: Some(id),
        }) => ImportDelivery::evaluating(heap, jobs, owner, id, namespace)?,
        _ => ImportDelivery::ready(heap, jobs, owner, result.map(|module| module.namespace))?,
    };
    delivery.enqueue(host, budget)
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
            Job::ImportReaction { reaction, .. } => (reaction.namespace, Some(reaction.evaluation)),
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
