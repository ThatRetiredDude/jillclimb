//! Authority and realm-local identity for queued dynamic module requests.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::TopLevel;
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost, ImportDelivery, ObjectKind, Render, Strings};
use jillclimb_import_permission::ImportAttributes;
use jillclimb_jobs::{Job, JobHost, Jobs};
use jillclimb_module_graph::{FreshRoot, LinkContext, LinkError, LinkFailure, ModuleLoader};
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::{ObjectId, StringId, Value};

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

/// Only the original request or a verified static dependency may be named.
/// In particular do not retain a heap slice across a storage reservation.
#[derive(Clone, Copy)]
enum Message<'a> {
    Request(&'static str, StringId),
    Link(LinkContext<'a>),
}

impl<H: Host> Render<H> for Message<'_> {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        match self {
            Self::Request(reason, id) => {
                let units = strings.get(id).ok_or(Fault::InvalidState)?;
                let text = reason
                    .encode_utf16()
                    .chain(" ".encode_utf16())
                    .chain(jillclimb_json::quoted(units));
                pin!(write(host, budget, output, text)).await
            }
            Self::Link(context) => pin!(write(host, budget, output, context.units())).await,
        }
    }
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
        Err(LinkError::Guest(failure)) => Ok(Dispatch::Reject(failure)),
        Err(LinkError::Fault(error)) => Err(error),
    }
}

/// Resolve only guest spellings before the error allocation. The loader's
/// class is not evidence of a missing module or of any private host path.
pub async fn reject<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &[TopLevel<B>],
    failure: LinkFailure,
    specifier: StringId,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]> + Sync,
{
    let message = match failure {
        LinkFailure::Dependency { .. } => {
            Message::Link(failure.context(programs).ok_or(Fault::InvalidState)?)
        }
        LinkFailure::Loader(_) | LinkFailure::PrivateDependency => {
            Message::Request(failure.reason().message(), specifier)
        }
    };
    let object = pin!(jillclimb_error_object::rendered(
        host,
        budget,
        heap,
        failure.kind().prototype(),
        message
    ))
    .await?;
    Ok(Value::Object(object))
}

async fn write<H>(
    host: &H,
    budget: &mut Budget,
    mut output: Option<&mut [u16]>,
    units: impl Iterator<Item = u16>,
) -> Result<usize, Fault<H::Error>>
where
    H: Host,
{
    let mut length = 0usize;
    for unit in units {
        budget.charge_fuel(host, 1).await?;
        if let Some(dest) = &mut output {
            *dest.get_mut(length).ok_or(Fault::Capacity)? = unit;
        }
        length = length.checked_add(1).ok_or(Fault::Overflow)?;
    }
    Ok(length)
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
