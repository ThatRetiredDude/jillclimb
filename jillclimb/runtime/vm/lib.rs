//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::ops::ControlFlow;
use core::pin::pin;

use jillclimb_atomics_wait::NextTimeout;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bootstrap::Pristine;
use jillclimb_buffers::{BindError, BufferHost, Buffers, SharedId};
use jillclimb_builtin::{BuiltinHost, ClockHost, EntropyHost};
use jillclimb_bytecode::{
    FunctionId, FunctionKind, Goal, Instruction, Program, Register, TopLevel, TopLevelGoal,
};
use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_cursor::{Cursor, FrameReturn};
use jillclimb_environment::{BindingKind, EnvironmentAccess, Environments, SnapshotLink};
use jillclimb_extension::{
    ExtensionHost, ExtensionId, HostBinding, HostFunctionKey, Installation, OrdinaryProperty,
    OwnValue,
};
use jillclimb_frames::{Arguments, RegisterHost, Stack, StackHost, StackRoots, View};
use jillclimb_functions::Invocation;
use jillclimb_gc::{Gc, Space};
use jillclimb_handler::FrameSite;
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind};
use jillclimb_host_roots::{HandleId, OwnedValue, Retain, RootHost, Roots, ServiceRoot};
use jillclimb_host_value::{Epoch, Epochs, Inputs};
use jillclimb_import_permission::{ImportAttributes, ImportGrant, ImportHost};
use jillclimb_intrinsic::{Builtin, Intrinsic, JsonMethod};
use jillclimb_jobs::{Function as PromiseFunction, Job, JobHost, Jobs, OwnedJobs, Settlement};
use jillclimb_lexical::Bindings;
use jillclimb_module_graph::{
    DynamicRequest, Evaluation, Graph, LinkError, LinkFailure, ModuleKey, ModuleLoader, Scratch,
};
use jillclimb_module_jobs::{Dispatch, ModuleResult};
use jillclimb_module_state::{
    ModuleStateHost, Modules, NestedJobs, Outcome, Prior, Readiness, Release,
};
use jillclimb_modules::Instance;
use jillclimb_policy::{
    Budget, Capability, Fault, Host, OwnedBudget, Policy, Resource, SetupAuthority, Stop, live,
};
use jillclimb_programs::{AdapterId, AdapterSource, CodeId, Pending, ProgramHost, Programs};
use jillclimb_realm_lease::{Changes, Owner, ReadLease, Slot, SnapshotEdit, WriteLease};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_shared_wait::{Agent, WaitQueue};
use jillclimb_snapshot::{
    CapturedCheckpoint, Checkpoint, Decoder, Encoder, Reader, RestoredObjects, RootKey,
    SavedObject, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_value::{ObjectId, RealmId, Value};
use jillclimb_vm_call::{
    Activation, Async, CallAction, CallArgs, Calls, Flow, Generator, GuestError,
};
use jillclimb_vm_dynamic::DynamicCompiler;
use jillclimb_vm_flow::{Step, write};
use jillclimb_vm_step::{Access, Action};

pub use jillclimb_host_value::{
    BigIntHandle, ObjectHandle, StringHandle, SymbolHandle, ValueHandle,
};
pub use jillclimb_realm_lease::Lock;

// Amortize full tracing across allocations. Count both arena slots
// and storage owned outside the arena, such as ArrayBuffer bytes.
const MIN_GC_PRESSURE: usize = 8192;

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime:
    BuiltinHost
    + ExtensionHost
    + RootHost
    + EnvironmentAccess<EnvironmentError = <Self as Host>::Error>
    + ClockHost<<Self as Host>::Error>
    + EntropyHost<<Self as Host>::Error>
    + StackHost<Activation, StackError = <Self as Host>::Error>
    + SuspensionAccess<Activation>
    + ProgramHost
    + ModuleStateHost
    + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
    + BigIntHost
    + BufferHost
    + DynamicCompiler
    + ImportAttributes
    + SecondaryRealmHost
    + CollectionAccess<CollectionError = <Self as Host>::Error>
{
    type GcSlots: AsMut<[jillclimb_gc::GcSlot]>;
    /// Local scratch only. No I/O, callbacks or re-entry.
    fn gc_slots(&self, len: usize) -> Result<Self::GcSlots, Fault<Self::Error>>;
}

/// One isolated guest instance. Cumulative execution charges survive calls.
/// A suspended execution future retains exclusive access. Cancelling or
/// dropping it can retire the realm and cannot undo completed host effects.
///
/// Calls, inspection and service grants accept handles issued by this
/// instance. Collection retires temporary handles before recycling any
/// slots. A restore issues fresh identities even if slot numbers match.
/// Raw results from [`Self::execute`] are observations only. Use
/// [`Self::execute_owned`] to keep a result or exception across a
/// snapshot or another operation that could compact the heap.
pub struct Realm<'h, H: Runtime> {
    host: &'h H,
    name: Option<&'h str>,
    imports: Option<ImportGrant>,
    agent: Option<Agent<'h>>,
    template: Option<&'h Pristine<H>>,
    restored: Option<RestoredObjects>,
    roots: Roots<'h, H>,
    epochs: Epochs,
    state: H::Lock<Slot<State<H>>>,
}

impl<'h, H: Runtime + ImportHost> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self::with_state(Initial::new(host, policy))
    }

    /// Validate all sections and EOF in isolation under the tighter of
    /// the saved and current limits. Spent fuel above the new limit stays
    /// recorded and leaves zero credit.
    ///
    /// Recreate realms with missing locale or adapter metadata, or with
    /// bytecode that cannot safely unwind a private class scope. Even a
    /// recent snapshot can contain migrated code. Restore cannot identify
    /// lost grants or undo past effects in an image an older reader already
    /// accepted and saved again. Use only images whose history you trust.
    ///
    /// Duplicate checks temporarily count against the memory limit.
    /// Compact `BigInt` tables with more than 32 entries need four bytes
    /// per entry. Indexed tables reuse their buckets. Heavy collisions
    /// in the string index require 12 bytes per string record plus 12
    /// bytes per UTF-16 unit in the physical span of possible duplicates.
    ///
    /// Host functions start unbound. Use [`Self::restore_with_functions`]
    /// for functions registered with a stable key. Otherwise recover a
    /// trusted handle with [`Self::restored_object`] and call
    /// [`Self::bind_function`] only if every alias may use the service.
    pub async fn restore<R>(
        host: &'h H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        pin!(Self::restore_inner(
            host,
            policy,
            checkpoint,
            reader,
            None::<fn(_) -> _>
        ))
        .await
    }

    /// Restore an authenticated snapshot and authorize keyed host functions.
    /// Authenticate the stream and checkpoint together before calling this.
    /// Scope the resolver to the tenant and capabilities allowed on this resume.
    ///
    /// After validation and EOF, the resolver looks up each keyed function
    /// once, regardless of its aliases or current name. Return a local
    /// service to grant all aliases access, `None` to leave them unbound,
    /// or an error to reject the restore. Lookups must be bounded and
    /// synchronous. Unkeyed functions remain unbound.
    pub async fn restore_with_functions<R, F>(
        host: &'h H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
        resolve: F,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        F: FnMut(HostFunctionKey) -> Result<Option<ExtensionId>, H::Error> + Send,
    {
        pin!(Self::restore_inner(
            host,
            policy,
            checkpoint,
            reader,
            Some(resolve)
        ))
        .await
    }

    async fn restore_inner<R, F>(
        host: &'h H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
        resolve: Option<F>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        F: FnMut(HostFunctionKey) -> Result<Option<ExtensionId>, H::Error> + Send,
    {
        let mut state = State::new(policy);
        let mut input = pin!(state.restore_sections(host, policy, checkpoint, reader)).await?;
        let (roots, legacy_slots) = if input.legacy_gc() {
            let count = match &state.execution.heap {
                Some(heap) => heap.slot_count()?,
                None => 0,
            };
            (
                Roots::restore_legacy(host, &mut state.execution.budget, count),
                Some(count),
            )
        } else {
            let roots = Roots::restore(host, &mut input, &mut state.execution.budget, |v| {
                validate_root(
                    state.execution.heap.as_deref(),
                    &state.execution.integers,
                    v,
                )
            })?;
            (roots, None)
        };
        state.execution.gc_threshold = gc_limit(
            state.execution.heap.as_deref(),
            &state.execution.integers,
            &state.execution.environments,
            &state.execution.collections,
            &state.execution.budget,
        )
        .map_err(Fault::widen)?;
        let mut restored = input.finish_restore(&mut state.execution.budget)?;
        let secondary = state
            .execution
            .heap
            .as_deref()
            .is_some_and(Heap::has_secondary);
        let secondary_granted = |host: &H| {
            jillclimb_realm_permission::SecondaryRealmPermission::granted(host.secondary_realms())
        };
        let authorize = |receiver: &mut jillclimb_snapshot::CompletedRestore<'_, H>| {
            if secondary {
                receiver
                    .check_grant(Capability::SecondaryRealms, secondary_granted)
                    .map_err(Fault::widen)
            } else {
                Ok(())
            }
        };
        // EOF can revoke the child grant. Refuse before any keyed lookup.
        authorize(&mut restored)?;
        if let Some(resolve) = resolve {
            if let Some(heap) = &mut state.execution.heap {
                // Release the resolver while the grants can still roll back.
                heap.restore_functions(&mut restored, secondary_granted, resolve)?;
            } else {
                drop(resolve);
                restored.check()?;
            }
        }
        state.execution.buffers = state
            .execution
            .buffers
            .authorize_shared(&mut restored, secondary.then_some(secondary_granted))?;
        let imports = ImportGrant::sample(host);
        // Import sampling is the last grant callback before publication.
        authorize(&mut restored)?;
        state.execution.budget.check(host)?;
        if let (Some(owners), Some(heap)) = (H::OWNERS, &mut state.execution.heap) {
            heap.identify(owners).map_err(Fault::widen)?;
        }
        Ok(Self::with_state(Initial {
            host,
            state,
            imports,
            roots,
            restored: Some(RestoredObjects::new(checkpoint, legacy_slots)),
        }))
    }

    /// Copy pristine built-ins on first use. Storage, execution charges and
    /// capabilities belong to this host and realm alone.
    pub fn from_template(host: &'h H, policy: &Policy, template: &'h Pristine<H>) -> Self {
        let mut realm = Self::new(host, policy);
        realm.template = Some(template);
        realm
    }
}

impl<'h, H: Runtime> Realm<'h, H> {
    fn with_state(initial: Initial<'h, H>) -> Self {
        let Initial {
            host,
            mut state,
            imports,
            roots,
            restored,
        } = initial;
        state.execution.budget.start_execution();
        Self {
            host,
            name: None,
            imports,
            template: None,
            agent: None,
            restored,
            roots,
            epochs: Epochs::new(),
            state: H::Lock::occupied(Slot::new(state)),
        }
    }

    /// Label top-level backtrace frames. Only the host can read this label.
    /// Snapshots omit it so the restoring host can name each new instance.
    pub const fn with_name(mut self, name: &'h str) -> Self {
        self.name = Some(name);
        self
    }

    /// The label set by [`Self::with_name`].
    pub const fn name(&self) -> Option<&'h str> {
        self.name
    }

    /// Export an idle realm. Store the returned checkpoint separately from
    /// untrusted guest data. Discard partial output after any error.
    pub fn snapshot<W>(
        &self,
        writer: &mut W,
    ) -> Result<CapturedCheckpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let mut lease = WriteLease::new(self).ok_or(SnapshotError::Busy)?;
        let state = lease.inspect().map_err(Stop::fault)?;
        match self.snapshot_blocker(state)? {
            Some(SnapshotBlocker::ExternalWait) => Err(SnapshotError::Busy),
            Some(SnapshotBlocker::Disposal) => Err(Fault::Unsupported.into()),
            None => self.export(lease, writer),
        }
    }

    /// Keep this header provisional while an extension writes its stream.
    /// The heap lease ends before invoking the extension writer.
    pub fn snapshot_for_peer<W>(
        &self,
        writer: &mut W,
        owner: jillclimb_extension::ExtensionOwner,
        service: ServiceRoot,
    ) -> Result<PeerCapture<'_, H>, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let mut lease = WriteLease::new(self).ok_or(SnapshotError::Busy)?;
        let state = lease.inspect().map_err(Stop::fault)?;
        let object = service.key();
        self.roots.local_id(object).ok_or(SnapshotError::Unbound)?;
        if state
            .execution
            .heap
            .as_deref()
            .and_then(Heap::extension_owner)
            != Some(owner)
        {
            return Err(SnapshotError::Unbound);
        }
        match self.snapshot_blocker(state)? {
            Some(SnapshotBlocker::ExternalWait) => return Err(SnapshotError::Busy),
            Some(SnapshotBlocker::Disposal) => return Err(Fault::Unsupported.into()),
            None => {}
        }
        let header = self.export(lease, writer)?;
        let selected = header.object(object).ok_or(SnapshotError::Unbound)?;
        Ok(PeerCapture {
            host: self.host,
            header: Some((header, selected)),
        })
    }

    /// Save now, or wait for a turn boundary at which all continuations
    /// can be serialized. Keep polling and funding the active operation,
    /// drive async disposal jobs and deliver or expire external atomic waits.
    /// The waiter runs no guest code and leaves the writer untouched while
    /// waiting. A wake requests a recheck without reserving the next turn.
    ///
    /// Only one waiter can register. A second returns `Busy`. Dropping
    /// the future withdraws the request. Permanent errors are returned
    /// without retrying an export or its host callbacks.
    pub async fn wait_snapshot<W>(
        &self,
        writer: &mut W,
    ) -> Result<CapturedCheckpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer + Send,
    {
        let mut wait = SnapshotEdit::new(self).ok_or(SnapshotError::Busy)?;
        let mut lease = wait
            .acquire(|lease| {
                if self.host.cancelled() {
                    return Err(Fault::Cancelled.into());
                }
                let Some(lease) = lease else {
                    return Ok(false);
                };
                let state = lease.inspect().map_err(Stop::fault)?;
                Ok::<_, SnapshotError<H::Error, W::Error>>(self.snapshot_blocker(state)?.is_none())
            })
            .await?;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        let (stores, budget) = state.collector();
        let (_, count, bytes) = stores.size().map_err(Fault::widen)?;
        if !stores.empty(self, count) {
            // A tighter fuel limit must not block a checkpoint.
            let mut setup = budget.host_setup();
            pin!(setup.budget().memory(self.host, bytes))
                .await
                .map_err(jillclimb_policy::Stop::fault)?;
        }
        self.export(lease, writer)
    }

    /// After publishing host cancellation, wake a parked snapshot waiter.
    /// Ordinary lease releases notify the waiter automatically.
    pub fn wake_snapshot(&self) {
        Slot::wake(&self.state);
    }

    fn snapshot_blocker(
        &self,
        state: &State<H>,
    ) -> Result<Option<SnapshotBlocker>, Fault<H::Error>> {
        state.execution.budget.status()?;
        self.collection_blocker(&state.execution.suspensions)
    }

    /// An executing guest owns cancellation seen during preflight, even
    /// when it prevents collection from starting.
    fn can_collect(
        &self,
        suspensions: &Suspensions<H, Activation>,
        budget: &mut Budget,
    ) -> Result<bool, Fault<H::Error>> {
        budget.status()?;
        match self.collection_blocker(suspensions) {
            Ok(blocker) => Ok(blocker.is_none()),
            Err(Fault::Cancelled) => Err(budget.cancel().fault()),
            Err(fault) => Err(fault),
        }
    }

    fn collection_blocker(
        &self,
        suspensions: &Suspensions<H, Activation>,
    ) -> Result<Option<SnapshotBlocker>, Fault<H::Error>> {
        if self.host.cancelled() {
            return Err(Fault::Cancelled);
        }
        // The external wait queue must deliver or expire its registration
        // before a restored copy can safely assume responsibility.
        if self.agent.as_ref().is_some_and(Agent::occupied) {
            return Ok(Some(SnapshotBlocker::ExternalWait));
        }
        if suspensions.blocked() {
            return Ok(Some(SnapshotBlocker::Disposal));
        }
        Ok(None)
    }

    fn export<W>(
        &self,
        mut lease: WriteLease<'_, State<H>, H::Lock<Slot<State<H>>>>,
        writer: &mut W,
    ) -> Result<CapturedCheckpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.collect(self, changes)?;
        lease.publish().map_err(Stop::fault)?;
        let state = lease.inspect().map_err(Stop::fault)?;
        let State {
            modules,
            execution:
                Execution {
                    budget,
                    heap,
                    environments,
                    programs,
                    jobs,
                    integers,
                    buffers,
                    suspensions,
                    collections,
                    gc_threshold: _,
                },
        } = state;
        let mut out = Encoder::realm(self.host, writer, budget, suspensions.len())?;
        out.named_flag(
            "secondary_realms",
            heap.as_deref().is_some_and(Heap::has_secondary),
        )?;
        programs.write_snapshot(&mut out)?;
        integers.write_snapshot(&mut out)?;
        buffers.write_snapshot(self.host, &mut out)?;
        out.named_flag("has_heap", heap.is_some())?;
        if let Some(heap) = heap {
            collections.write_snapshot(&mut out)?;
            heap.write_snapshot(&mut out)?;
            jillclimb_job_snapshot::write_snapshot(&mut out, heap, jobs)?;
        } else if jobs.capacity() != 0 || buffers.count() != 0 {
            return Err(Fault::InvalidState.into());
        }
        environments.write_snapshot(&mut out)?;
        if budget.used(Resource::Modules) != 0 {
            modules.write_snapshot(&mut out)?;
        }
        if !suspensions.is_empty() {
            jillclimb_activation_snapshot::Links {
                jobs,
                heap: heap.as_deref().ok_or(Fault::InvalidState)?,
                programs,
                environments,
                integers,
            }
            .write(&mut out, suspensions)?;
        }
        self.roots.finish_realm(out)
    }

    /// Recover an object selected by this realm's exact checkpoint.
    /// Host functions still require a separate service grant.
    pub fn restored_object(
        &self,
        object: SavedObject,
    ) -> Result<OwnedObject<'_>, ExecutionError<H::Error>> {
        let id = self.restored_id(object)?;
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        lease.state().ok_or(Fault::InvalidState)?;
        Ok(OwnedObject(
            self.roots.claim_restored_object(id).map_err(Fault::widen)?,
        ))
    }

    /// Legacy slots cease to identify their original objects after compaction.
    pub fn legacy_object(
        &self,
        object: SavedObject<ObjectId>,
    ) -> Result<OwnedObject<'_>, ExecutionError<H::Error>> {
        let id = self
            .restored
            .and_then(|o| o.legacy(object))
            .ok_or(Fault::InvalidState)?;
        let mut lease = WriteLease::new(self).ok_or(ExecutionError::Busy)?;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        if !self.roots.legacy(id) {
            return Err(Fault::InvalidState.into());
        }
        state
            .execution
            .heap
            .as_ref()
            .ok_or(Fault::InvalidState)?
            .kind(id)?;
        Ok(OwnedObject(
            self.roots
                .own(&mut state.execution.budget, Value::Object(id))?,
        ))
    }

    fn restored_id(&self, object: SavedObject) -> Result<HandleId, Fault<H::Error>> {
        self.restored
            .and_then(|o| o.resolve(object))
            .ok_or(Fault::InvalidState)
    }

    /// A saved root can hold a primitive as well as an object.
    pub fn restored_value(
        &self,
        saved: SavedObject,
    ) -> Result<OwnedValue<'_>, ExecutionError<H::Error>> {
        let id = self.restored_id(saved)?;
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        lease.state().ok_or(Fault::InvalidState)?;
        Ok(self.roots.claim_restored(id).map_err(Fault::widen)?)
    }

    /// A root number alone cannot identify the realm issuing a checkpoint.
    pub fn root_key(&self, value: &OwnedValue<'_>) -> Result<RootKey, ExecutionError<H::Error>> {
        self.roots.local(value).map_err(Fault::widen)?;
        Ok(value.key())
    }

    /// Consume an identity persisted in this instance.
    pub fn claim_object(&self, key: RootKey) -> Result<OwnedObject<'_>, ExecutionError<H::Error>> {
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        lease.state().ok_or(Fault::InvalidState)?;
        Ok(OwnedObject(
            self.roots.claim_object(key).map_err(Fault::widen)?,
        ))
    }

    pub fn persist(&self, value: OwnedValue<'_>) -> Result<RootKey, ExecutionError<H::Error>> {
        self.roots.local(&value).map_err(Fault::widen)?;
        Ok(jillclimb_host_roots::persist(value).map_err(Fault::widen)?)
    }

    pub fn claim(&self, key: RootKey) -> Result<OwnedValue<'_>, ExecutionError<H::Error>> {
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        lease.state().ok_or(Fault::InvalidState)?;
        Ok(self.roots.claim(key).map_err(Fault::widen)?)
    }

    pub fn retain(&self, value: ValueHandle) -> Result<OwnedValue<'_>, ExecutionError<H::Error>> {
        let mut lease = WriteLease::new(self).ok_or(ExecutionError::Busy)?;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        let value =
            jillclimb_host_value::resolve(self.epoch()?, value).ok_or(Fault::InvalidState)?;
        validate_root(
            state.execution.heap.as_deref(),
            &state.execution.integers,
            value,
        )?;
        Ok(self.roots.own(&mut state.execution.budget, value)?)
    }

    pub fn retain_object(
        &self,
        object: ObjectHandle,
    ) -> Result<OwnedObject<'_>, ExecutionError<H::Error>> {
        Ok(OwnedObject(self.retain(object.value())?))
    }

    /// Read the current slot and compaction epoch under the same lease.
    pub fn value_handle(
        &self,
        value: &OwnedValue<'_>,
    ) -> Result<ValueHandle, ExecutionError<H::Error>> {
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        lease.state().ok_or(Fault::InvalidState)?;
        Ok(self.capture(self.roots.local(value).map_err(Fault::widen)?)?)
    }

    pub fn object_handle(
        &self,
        object: &OwnedObject<'_>,
    ) -> Result<ObjectHandle, ExecutionError<H::Error>> {
        Ok(self
            .value_handle(object.as_value())?
            .object()
            .ok_or(Fault::InvalidState)?)
    }

    fn epoch(&self) -> Result<Epoch, Fault<H::Error>> {
        self.epochs.current().ok_or(Fault::Overflow)
    }

    fn issue_object(&self, id: ObjectId) -> Result<ObjectHandle, Fault<H::Error>> {
        Ok(jillclimb_host_value::object(self.epoch()?, id))
    }

    /// Check the issuing live realm before exporting data to a host writer.
    /// This does not grant a service or select a slot in a saved checkpoint.
    pub fn owns_object(&self, object: ObjectHandle) -> bool {
        self.local_object(object).is_ok()
    }

    fn local_object(&self, object: ObjectHandle) -> Result<ObjectId, Fault<H::Error>> {
        jillclimb_host_value::local(self.epoch()?, object).ok_or(Fault::InvalidState)
    }

    fn capture(&self, value: Value) -> Result<ValueHandle, Fault<H::Error>> {
        Ok(jillclimb_host_value::issue(self.epoch()?, value))
    }

    /// Read an idle realm's current charge without spending fuel. Live
    /// resources report current reservations, cumulative resources report
    /// all work charged so far.
    pub fn used(&self, resource: Resource) -> Result<usize, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        Ok(state.execution.budget.used(resource))
    }

    /// Inspect UTF-16 code units, including unpaired surrogates. The handle
    /// must originate in this realm. Execution stays excluded during the read.
    pub fn with_string<T>(
        &self,
        id: StringHandle,
        read: impl FnOnce(&[u16]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let id = jillclimb_host_value::local(self.epoch()?, id).ok_or(Fault::InvalidState)?;
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        Ok(read(heap.string(id)?))
    }

    /// Install a new binding on the global object or an ordinary object
    /// from this realm. Existing own properties cannot be replaced.
    pub async fn install(
        &self,
        parent: Option<ObjectHandle>,
        name: &str,
        binding: HostBinding,
    ) -> Result<ObjectHandle, ExecutionError<H::Error>> {
        self.install_binding(parent, name, Installation::Binding(binding))
            .await
    }

    /// Install a `Function` or `KeyedFunction` for calls and construction
    /// without invoking the service. Both operations require the host to
    /// grant `ExtensionHost::native_service` at dispatch.
    ///
    /// The method's context is the guest-visible parent or global. Calls
    /// pass the usual receiver. Construction passes the actual new target
    /// instead of allocating a receiver. The service must choose a prototype
    /// and return an object. The method has no own `prototype` by default.
    ///
    /// The handle controls the private grant for all aliases, not the public
    /// method. Use [`Self::retain_object`] to keep it across collection.
    pub async fn install_constructor(
        &self,
        parent: Option<ObjectHandle>,
        name: &str,
        binding: HostBinding,
        method: u32,
    ) -> Result<ObjectHandle, ExecutionError<H::Error>> {
        let binding = binding.initializer().ok_or(Fault::InvalidState)?;
        self.install_binding(parent, name, Installation::Constructor(binding, method))
            .await
    }

    async fn install_binding(
        &self,
        parent: Option<ObjectHandle>,
        name: &str,
        binding: Installation,
    ) -> Result<ObjectHandle, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let parent = parent.map(|handle| self.local_object(handle)).transpose()?;
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let (budget, setup) = state.execution.budget.authorize_setup();
        let heap = pin!(self.heap(budget, &setup, &mut state.execution.heap)).await?;
        let mut setup = state.execution.budget.host_setup();
        let object = pin!(jillclimb_extension::install(
            self.host,
            setup.budget(),
            heap,
            parent,
            name,
            binding,
        ))
        .await?;
        changes.mark();
        drop(setup);
        lease.publish().map_err(Stop::fault)?;
        Ok(self.issue_object(object)?)
    }

    /// Call a private host function with no arguments and install its fresh
    /// result on the global. The returned handle controls all its methods.
    /// Use during trusted setup before guest code can alter intrinsics.
    /// Setup charges live storage and preserves guest fuel. If initialization
    /// fails or is interrupted after the grant is created, discard this realm.
    pub async fn install_extension(
        &self,
        name: &str,
        binding: HostBinding,
    ) -> Result<OwnedObject<'_>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let binding = binding.initializer().ok_or(Fault::InvalidState)?;
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let execution = &mut state.execution;
        let (budget, setup) = execution.budget.authorize_setup();
        let heap = pin!(self.heap(budget, &setup, &mut execution.heap)).await?;
        let mut setup = execution.budget.host_setup();
        let budget = setup.budget();
        let epoch = self.epoch()?;
        let prepared = pin!(jillclimb_extension::initializer(
            self.host,
            budget,
            heap,
            &self.roots,
            name,
            binding
        ))
        .await?;
        changes.mark();
        let handle = pin!(jillclimb_extension::initialize(
            prepared,
            &mut execution.integers,
            &mut execution.buffers,
            &mut execution.collections,
            epoch
        ))
        .await?;
        drop(setup);
        lease.publish().map_err(Stop::fault)?;
        Ok(OwnedObject(handle))
    }

    /// Read the live heap identity for regranting a stateful service.
    pub fn extension_owner(
        &self,
    ) -> Result<jillclimb_extension::ExtensionOwner, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        lease
            .state()
            .and_then(|state| state.execution.heap.as_deref())
            .and_then(Heap::extension_owner)
            .ok_or_else(|| Fault::InvalidState.into())
    }

    /// Explicitly grant a fixed private mirror to a service. Restore
    /// preserves bytes and protection but requires fresh host authorization.
    /// Select the object and service from authenticated host metadata.
    pub fn authorize_mirror(
        &self,
        object: ObjectHandle,
        service: ExtensionId,
    ) -> Result<jillclimb_extension::MirrorKey, ExecutionError<H::Error>> {
        let mut lease = WriteLease::new(self).ok_or(ExecutionError::Busy)?;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        let object = self.local_object(object)?;
        let execution = &mut state.execution;
        let key = jillclimb_extension::authorize_mirror(
            self.host,
            &mut execution.budget,
            execution.heap.as_deref().ok_or(Fault::InvalidState)?,
            &mut execution.buffers,
            object,
            service,
        )?;
        lease.publish().map_err(Stop::fault)?;
        Ok(key)
    }

    /// Explicitly bind a host function or revoke all its aliases with
    /// `None`. Revocation applies to this instance. Snapshots retain the key
    /// and require fresh authorization. Never take
    /// the service or the identity to authorize from an untrusted snapshot.
    pub fn bind_function(
        &self,
        object: ObjectHandle,
        service: Option<ExtensionId>,
    ) -> Result<(), ExecutionError<H::Error>> {
        self.update_service(|heap, budget| {
            let object = self.local_object(object)?;
            jillclimb_extension::bind(self.host, budget, heap, object, service)
        })
    }

    /// Restore a private service once, on the same lease that selects the
    /// live owner. A second store must not roll back the first one's effects.
    pub fn claim_restored_function(
        &self,
        object: SavedObject,
        service: ExtensionId,
        accept: impl FnOnce() -> Result<(), Fault<H::Error>>,
    ) -> Result<(jillclimb_extension::ExtensionOwner, ServiceRoot), ExecutionError<H::Error>> {
        let object = self.restored_id(object)?;
        self.update_service(|heap, budget| {
            let id = self.roots.pending_service(object).map_err(Fault::widen)?;
            let owner = heap.extension_owner().ok_or(Fault::InvalidState)?;
            let root = heap.claim_service(self.host, budget, id, service, || {
                let pending = self
                    .roots
                    .restored_service(object, id)
                    .map_err(Fault::widen)?;
                // Refusal restores the saved claim before changing the heap grant.
                accept()?;
                Ok(pending.commit())
            })?;
            Ok((owner, root))
        })
    }

    /// Reconnect a native service in an authenticated restored realm.
    /// Require the corresponding native method and, for a keyed function,
    /// the receiving host's grant. Refusal keeps the saved claim available.
    pub fn claim_restored_extension(
        &self,
        object: SavedObject,
        service: ExtensionId,
        accept: impl FnOnce() -> Result<(), Fault<H::Error>>,
    ) -> Result<(jillclimb_extension::ExtensionOwner, ServiceRoot), ExecutionError<H::Error>> {
        let object = self.restored_id(object)?;
        self.update_service(|heap, budget| {
            let id = self.roots.pending_service(object).map_err(Fault::widen)?;
            let owner = heap.extension_owner().ok_or(Fault::InvalidState)?;
            let root = heap.claim_native_service(self.host, budget, id, service, || {
                let pending = self
                    .roots
                    .restored_service(object, id)
                    .map_err(Fault::widen)?;
                // Refusal restores the saved claim before changing the heap grant.
                if !self.host.native_service(service) {
                    return Err(Fault::MissingCapability(Capability::Extension));
                }
                // The permission callback may also stop this realm. Check
                // before the peer accepts and while the claim can roll back.
                if self.host.cancelled() {
                    return Err(Fault::Cancelled);
                }
                accept()?;
                Ok(pending.commit())
            })?;
            Ok((owner, root))
        })
    }

    fn update_service<T>(
        &self,
        update: impl FnOnce(&mut Heap<H>, &mut Budget) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = state.execution.heap.as_mut().ok_or(Fault::InvalidState)?;
        state.execution.budget.check(self.host)?;
        let result = update(heap, state.execution.budget.host_setup().budget())?;
        changes.mark();
        lease.publish().map_err(Stop::fault)?;
        Ok(result)
    }

    /// Authorize an isolated `SharedArrayBuffer` to use an existing
    /// host block. All views observe the replacement. The isolated bytes
    /// are discarded, never copied into another agent's memory. Only grant
    /// known objects from this instance. This is a one-time operation.
    pub async fn bind_shared(
        &self,
        object: ObjectHandle,
        key: SharedId,
    ) -> Result<(), BindError<H::Error>> {
        self.bind_shared_inner(object, key)
            .await
            .map_err(|e| e.map_fault(Fault::widen))
    }

    async fn bind_shared_inner(
        &self,
        object: ObjectHandle,
        key: SharedId,
    ) -> Result<(), BindError<Infallible>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(BindError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let owner = self.epochs.current().ok_or(Fault::Overflow)?;
        let object = jillclimb_host_value::local(owner, object).ok_or(Fault::InvalidState)?;
        let heap = state.execution.heap.as_ref().ok_or(BindError::WrongKind)?;
        let mut setup = state.execution.budget.host_setup();
        let id = jillclimb_extension::eligible(self.host, setup.budget(), heap, object).await?;
        state
            .execution
            .buffers
            .bind(self.host, setup.budget(), id, key)
            .await?;
        changes.mark();
        drop(setup);
        lease.publish().map_err(Stop::fault)?;
        Ok(())
    }

    /// Opt this instance into one host cluster. Grants to shared blocks
    /// are separate. Restore always requires fresh authorization. Enrollment
    /// polls cancellation but cannot produce a host service error.
    pub fn join_wait_queue(
        &mut self,
        queue: &'h WaitQueue<'h>,
    ) -> Result<(), BindError<Infallible>> {
        let agent = {
            let Some(mut lease) = WriteLease::new(self) else {
                return Err(BindError::Busy);
            };
            let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
            state
                .execution
                .budget
                .poll(self.host)
                .map_err(jillclimb_policy::Stop::fault)?;
            if self.agent.is_some() {
                return Err(BindError::AlreadyBound);
            }
            let agent = Agent::join(
                self.host,
                state.execution.budget.host_setup().budget(),
                queue,
            )?;
            state
                .execution
                .budget
                .poll(self.host)
                .map_err(jillclimb_policy::Stop::fault)?;
            agent
        };
        self.agent = Some(agent);
        Ok(())
    }

    /// Inspect a realm-local `BigInt` while execution is excluded. The callback
    /// receives a negative flag and the magnitude, least significant word
    /// first. Zero has no words and is never negative.
    pub fn with_bigint<T>(
        &self,
        id: BigIntHandle,
        read: impl FnOnce(bool, &[u32]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let id = jillclimb_host_value::local(self.epoch()?, id).ok_or(Fault::InvalidState)?;
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let integer = state.execution.integers.get(id)?;
        Ok(read(integer.negative(), integer.limbs()))
    }

    /// Visit the primary realm's script lexicals, then its own enumerable
    /// string globals. A lexical can shadow a property of the same name.
    /// `None` means an uninitialized lexical or an accessor, never a call
    /// to the getter. Installed host properties and built-ins start hidden.
    ///
    /// Inspection spends no guest fuel. Return `Break` to stop early. The
    /// realm stays busy until this call returns, including during callbacks.
    pub fn inspect_bindings(
        &self,
        mut visit: impl FnMut(&[u16], GlobalBinding, Option<ValueHandle>) -> ControlFlow<()>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        state.execution.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled.into());
        }
        let Some(heap) = &state.execution.heap else {
            return Ok(());
        };
        let owner = self.epoch()?;
        let retain = |value| jillclimb_host_value::issue(owner, value);
        let flow = state
            .execution
            .environments
            .visit_global(|name, kind, value| {
                if self.host.cancelled() {
                    return Err(Fault::Cancelled);
                }
                let kind = match kind {
                    BindingKind::Mutable => GlobalBinding::Mutable,
                    BindingKind::Immutable => GlobalBinding::Immutable,
                    BindingKind::FunctionName | BindingKind::Import(_) | BindingKind::EvalVar => {
                        return Err(Fault::InvalidState);
                    }
                };
                if let Some(value) = value {
                    heap.check_value(value)?;
                }
                Ok(visit(heap.string(name)?, kind, value.map(retain)))
            })?;
        if flow.is_continue() {
            let global = heap.intrinsic_in(RealmId::PRIMARY, Intrinsic::Global)?;
            heap.visit_enumerable(self.host, global, usize::MAX, |name, value| {
                visit(name, GlobalBinding::Property, value.map(retain))
            })?;
        }
        Ok(())
    }

    /// Inspect an ordinary object, error or guest function from this realm.
    /// Other object kinds return `None`. Never run getters or follow prototypes.
    pub fn inspect_object(
        &self,
        object: ObjectHandle,
        key: &[u16],
    ) -> Result<Option<OrdinaryProperty>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let object = self.local_object(object)?;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        state.execution.budget.check(self.host)?;
        let result = jillclimb_extension::inspect_ordinary(
            self.host,
            state.execution.budget.host_setup().budget(),
            heap,
            &state.execution.integers,
            object,
            key,
            self.epoch()?,
        );
        state.execution.budget.check(self.host)?;
        Ok(result?)
    }

    /// Locate a function in a submitted UTF-8 script or module without
    /// running guest code. Lend the defining program's bytes and the
    /// function's half-open byte range. The host can bound its read before
    /// decoding. The realm stays busy through the callback.
    ///
    /// Return `None` for wrappers, native functions, adapters and generated
    /// code. In particular, eval's referrer is not its defining program.
    pub fn inspect_function_source<T>(
        &self,
        object: ObjectHandle,
        read: impl FnOnce(&[u8], core::ops::Range<usize>) -> T,
    ) -> Result<Option<T>, ExecutionError<H::Error>> {
        let lease = ReadLease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let id = self.local_object(object)?;
        let execution = &lease.state().ok_or(Fault::InvalidState)?.execution;
        execution.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled.into());
        }
        let heap = execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        let ObjectKind::Function {
            program, function, ..
        } = heap.kind(id)?
        else {
            return Ok(None);
        };
        let code = CodeId(program);
        if execution.programs.source_of(code)? != Some(code) {
            return Ok(None);
        }
        let script = execution.programs.borrowed(code)?;
        let meta = script
            .function(FunctionId(function))
            .ok_or(Fault::InvalidState)?;
        let Some(bytes) = script.source_bytes() else {
            return Ok(None);
        };
        let start = usize::try_from(meta.source_start).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(meta.source_end).map_err(|_| Fault::Overflow)?;
        if bytes.get(start..end).ok_or(Fault::InvalidState)?.is_empty() {
            return Ok(None);
        }
        Ok(Some(read(bytes, start..end)))
    }

    /// Request a metered collection before a long idle period. Returns
    /// false without tracing if there are ready jobs, a collection blocker,
    /// no large heap buffer or insufficient scratch credit. A collection
    /// can invalidate unretained handles even if neither buffer shrinks.
    pub async fn collect_idle(&self) -> Result<bool, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let e = &mut state.execution;
        e.budget.check(self.host)?;
        if e.jobs.ready() != 0
            || !e.heap.as_deref().is_some_and(Heap::large_arena)
            || !self.can_collect(&e.suspensions, &mut e.budget)?
        {
            return Ok(false);
        }
        let (mut stores, budget) = state.collector();
        if let jillclimb_policy::Limit::Finite(limit) = budget.policy().limit(Resource::MemoryBytes)
        {
            let (_, _, scratch) = stores.size().map_err(Fault::widen)?;
            if scratch > limit.saturating_sub(budget.used(Resource::MemoryBytes)) {
                return Ok(false);
            }
        }
        let mut output = Value::Undefined;
        pin!(stores.automatic(self, Boundary::Idle(budget, &mut output), changes)).await?;
        lease.publish().map_err(Stop::fault)?;
        Ok(true)
    }

    /// Inspect the head of the ready job queue without consuming it or
    /// running guest code. An import still needs its loader. This excludes
    /// dormant reactions, remote notifications and timers.
    pub fn has_ready_job(&self) -> Result<bool, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.inspect().map_err(Stop::fault)?;
        let ready = state.execution.jobs.peek()?.is_some();
        lease.inspect().map_err(Stop::fault)?;
        Ok(ready)
    }

    /// Check stored native promises for an unhandled rejection, including
    /// detached promises and promises in secondary globals. This reports
    /// current state without keeping history or running guest code.
    /// A later handler or ready job can change the answer. No promise is marked
    /// handled and no rejection reason escapes this observation.
    pub fn has_unhandled_rejection(&self) -> Result<bool, ExecutionError<H::Error>> {
        let mut found = false;
        self.visit_rejections(|_| {
            found = true;
            ControlFlow::Break(())
        })?;
        Ok(found)
    }

    /// Identify a sole unhandled promise in this realm. This observation
    /// has the same effects as `has_unhandled_rejection`,
    /// but continues up to the second rejection or the end of the heap.
    /// Distinct promises can reject with the same reason.
    pub fn unhandled_rejections(&self) -> Result<UnhandledRejections, ExecutionError<H::Error>> {
        let mut result = UnhandledRejections::None;
        self.visit_rejections(|promise| {
            if result == UnhandledRejections::None {
                result = UnhandledRejections::One(promise);
                ControlFlow::Continue(())
            } else {
                result = UnhandledRejections::Multiple;
                ControlFlow::Break(())
            }
        })?;
        Ok(result)
    }

    fn visit_rejections(
        &self,
        mut visit: impl FnMut(ObjectHandle) -> ControlFlow<()>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, _)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        let owner = self.epoch()?;
        match state.visit_rejections(self.host, |id| {
            visit(jillclimb_host_value::object(owner, id))
        }) {
            Ok(()) => Ok(()),
            Err(error) => Err(ExecutionError::Fault(error.widen())),
        }
    }

    /// Classify an intrinsic error object by its internal slot and direct
    /// prototype. Guest-controlled names and accessors are never read.
    pub fn error_kind(
        &self,
        value: ValueHandle,
    ) -> Result<Option<ErrorKind>, ExecutionError<H::Error>> {
        match self.error_label(value)? {
            Some(ErrorLabel::Intrinsic(kind)) => Ok(Some(kind)),
            _ => Ok(None),
        }
    }

    /// Label a branded error for display without reading guest properties.
    /// A subclass or replaced prototype may hide the original constructor.
    pub fn error_label(
        &self,
        value: ValueHandle,
    ) -> Result<Option<ErrorLabel>, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let value =
            jillclimb_host_value::resolve(self.epoch()?, value).ok_or(Fault::InvalidState)?;
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let Value::Object(id) = value else {
            return Ok(None);
        };
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        if !matches!(heap.kind(id)?, ObjectKind::Error) {
            return Ok(None);
        }
        let Some(proto) = heap.prototype(id)? else {
            return Ok(Some(ErrorLabel::Other));
        };
        let realm = heap.realm_of(proto)?;
        for kind in [
            ErrorKind::Error,
            ErrorKind::Type,
            ErrorKind::Syntax,
            ErrorKind::Range,
            ErrorKind::Reference,
            ErrorKind::Eval,
            ErrorKind::Uri,
        ] {
            if proto == heap.intrinsic_in(realm, kind.prototype())? {
                return Ok(Some(ErrorLabel::Intrinsic(kind)));
            }
        }
        if proto == heap.intrinsic_in(realm, Intrinsic::AggregateErrorPrototype)? {
            return Ok(Some(ErrorLabel::Aggregate));
        }
        if proto == heap.intrinsic_in(realm, Intrinsic::SuppressedErrorPrototype)? {
            return Ok(Some(ErrorLabel::Suppressed));
        }
        Ok(Some(ErrorLabel::Other))
    }

    /// Classify a realm-local object without running guest code or spending
    /// guest fuel. Only ordinary objects and arrays expose properties: own,
    /// enumerable string keys in reverse insertion order. An accessor is
    /// reported as `OwnValue::Accessor`, never invoked.
    ///
    /// The second result is true when `max_slots` stopped the scan or the
    /// callback returned `Break`. The realm is busy during the callback.
    pub fn preview_object(
        &self,
        object: ObjectHandle,
        max_slots: usize,
        mut visit: impl FnMut(&[u16], OwnValue) -> ControlFlow<()>,
    ) -> Result<(ObjectPreview, bool), ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let id = self.local_object(object)?;
        let owner = self.epoch()?;
        let state = lease.state().ok_or(Fault::InvalidState)?;
        state.execution.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled.into());
        }
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        let kind = heap.kind(id)?;
        let preview = if let ObjectKind::Array { length, .. } = kind {
            ObjectPreview::Array(length)
        } else if matches!(kind, ObjectKind::Ordinary) {
            ObjectPreview::Ordinary
        } else if matches!(kind, ObjectKind::Proxy { .. }) {
            ObjectPreview::Proxy
        } else if matches!(kind, ObjectKind::Promise(_)) {
            ObjectPreview::Promise
        } else if matches!(
            kind,
            ObjectKind::PromiseFunction(PromiseFunction::Resolve(_))
        ) {
            ObjectPreview::Resolve
        } else if matches!(
            kind,
            ObjectKind::PromiseFunction(PromiseFunction::Reject(_))
        ) {
            ObjectPreview::Reject
        } else if let ObjectKind::Function {
            program, function, ..
        } = kind
            && state
                .execution
                .programs
                .function(CodeId(program), FunctionId(function))?
                .kind
                .is_async()
        {
            ObjectPreview::AsyncFunction
        } else if kind.is_callable() {
            ObjectPreview::Function
        } else {
            ObjectPreview::Opaque
        };
        let truncated = if matches!(preview, ObjectPreview::Ordinary | ObjectPreview::Array(_)) {
            heap.visit_enumerable(self.host, id, max_slots, |name, value| {
                visit(
                    name,
                    value.map_or(OwnValue::Accessor, |value| {
                        OwnValue::Data(jillclimb_host_value::issue(owner, value))
                    }),
                )
            })?
        } else {
            false
        };
        Ok((preview, truncated))
    }

    async fn heap<'a>(
        &self,
        budget: &mut Budget,
        setup: &SetupAuthority<'_>,
        heap: &'a mut Option<OwnedHeap<H>>,
    ) -> Result<&'a mut Heap<H>, Fault<H::Error>> {
        if heap.is_none() {
            let mut setup = setup.begin(budget)?;
            *heap = Some(if let Some(template) = self.template {
                pin!(template.instantiate(self.host, setup)).await?
            } else {
                pin!(jillclimb_bootstrap::initialize(self.host, setup.budget())).await?
            });
        }
        let heap = heap.as_deref_mut().ok_or(Fault::InvalidState)?;
        if let Some(owners) = H::OWNERS
            && heap.extension_owner().is_none()
        {
            heap.identify(owners).map_err(Fault::widen)?;
        }
        Ok(heap)
    }

    /// Decode UTF-8 JSON data using the original realm intrinsic. Invalid
    /// UTF-8 and invalid JSON both produce guest syntax errors. The input is
    /// data, never JavaScript source or a call to an overridable property.
    pub async fn parse_json(&self, bytes: &[u8]) -> Result<ValueHandle, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.execution.budget.enter(self.host).await?;
        let host = self.host;
        state.execution.budget.check(host)?;
        let (budget, setup) = state.execution.budget.authorize_setup();
        let mut frame = budget.reserve(host, live::Frames, 1)?;
        let heap = pin!(self.heap(&mut frame, &setup, &mut state.execution.heap)).await?;
        let input = pin!(jillclimb_json_builtin::input(host, &mut frame, heap, bytes)).await?;
        let step = if let Some(id) = input {
            let input = Value::String(id);
            changes.mark();
            pin!(jillclimb_builtin::dispatch(
                host,
                &mut frame,
                heap,
                Builtin::Json(JsonMethod::Parse),
                Call {
                    receiver: Value::Undefined,
                    new_target: None,
                    args: &[input],
                },
            ))
            .await?
        } else {
            BuiltinStep::Error(ErrorKind::Syntax)
        };
        let result = match step {
            BuiltinStep::Return(value) => Ok(value),
            BuiltinStep::Throw(value) => Err(ExecutionError::Exception(self.capture(value)?)),
            BuiltinStep::Error(kind) => {
                let value = pin!(jillclimb_bootstrap::guest_error(
                    host, &mut frame, heap, kind
                ))
                .await?;
                changes.mark();
                Err(ExecutionError::Exception(self.capture(value)?))
            }
        };
        drop(frame);
        let value = pin!(self.finish(&mut lease, result)).await?;
        Ok(self.capture(value)?)
    }

    /// Install a trusted host API implemented in JavaScript. Its frames
    /// forward the active script or module and have no import identity of
    /// their own. Never install guest-supplied code as an adapter.
    pub async fn install_adapter<B>(
        &self,
        source: AdapterSource<'_, B>,
    ) -> Result<(), ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let execution = &mut state.execution;
        execution.budget.enter(self.host).await?;
        let adapter = pin!(execution.programs.retain_adapter(
            self.host,
            &mut execution.budget,
            source
        ))
        .await?;
        changes.mark();
        let result = pin!(self.drive(
            execution,
            ActiveGraph::Realm(&mut state.modules),
            Entry::Adapter(adapter),
            changes
        ))
        .await;
        pin!(self.finish(&mut lease, result)).await.map(|_| ())
    }

    /// Return a temporary object stamped before releasing the execution lease.
    pub fn execute_object<B>(
        &self,
        program: &TopLevel<B>,
    ) -> impl Future<Output = Result<Option<ObjectHandle>, ExecutionError<H::Error>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        self.evaluate(program, None, |_, result| {
            Ok(self.capture(result?)?.object())
        })
    }

    /// Keep a short-lived result until the next collection.
    pub fn execute_value<B>(
        &self,
        program: &TopLevel<B>,
    ) -> impl Future<Output = Result<ValueHandle, ExecutionError<H::Error>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        self.evaluate(program, None, |_, result| Ok(self.capture(result?)?))
    }

    /// Run a program and identify its result for a possible host grant.
    /// A primitive result yields `None`. Check that the program selects the
    /// intended object before authorizing any service or shared block.
    pub fn execute_owned_object<B>(
        &self,
        program: &TopLevel<B>,
    ) -> impl Future<Output = Result<Option<OwnedObject<'_>>, ExecutionError<H::Error>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        self.evaluate(program, None, move |budget, result| {
            let value = result?;
            if matches!(value, Value::Object(_)) {
                Ok(Some(OwnedObject(self.roots.own(budget, value)?)))
            } else {
                Ok(None)
            }
        })
    }

    /// Root either completion before releasing the execution lease.
    pub fn execute_owned<B>(
        &self,
        program: &TopLevel<B>,
    ) -> impl Future<Output = Result<OwnedValue<'_>, ExecutionError<H::Error, OwnedValue<'_>>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        self.evaluate(program, None, move |budget, result| {
            self.own_result(budget, result)
        })
    }

    fn own_result(
        &self,
        budget: &mut Budget,
        result: Result<Value, ExecutionError<H::Error>>,
    ) -> Result<OwnedValue<'_>, ExecutionError<H::Error, OwnedValue<'_>>> {
        match result {
            Ok(value) => Ok(self.roots.own(budget, value)?),
            Err(ExecutionError::Exception(value)) => Err(ExecutionError::Exception(
                self.roots.own(budget, value.raw())?,
            )),
            Err(ExecutionError::Busy) => Err(ExecutionError::Busy),
            Err(ExecutionError::JobCallLimit) => Err(ExecutionError::JobCallLimit),
            Err(ExecutionError::Fault(error)) => Err(ExecutionError::Fault(error)),
        }
    }

    /// Run verified instructions without consuming or reparsing the program.
    /// Concurrent or recursive calls on this realm fail immediately.
    /// For modules the result follows `execute_module`. Use `execute_owned`
    /// to keep a result or exception across another execution or snapshot.
    pub fn execute<B>(
        &self,
        program: &TopLevel<B>,
    ) -> impl Future<Output = Result<Value, ExecutionError<H::Error>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        self.evaluate(program, None, |_, result| result)
    }

    /// Evaluate a script or standalone module as in [`Self::execute`], recording
    /// the final synchronous unwind into host storage. A handler (including
    /// finally) ends an unwind. Rethrows start a new one. Tail calls and
    /// asynchronous ancestry are absent. No guest properties are inspected.
    pub fn execute_with_trace<B>(
        &self,
        program: &TopLevel<B>,
        trace: &mut ExceptionTrace<'_>,
    ) -> impl Future<Output = Result<Value, ExecutionError<H::Error>>> + Send
    where
        B: AsRef<[u8]> + Sync,
    {
        trace.clear();
        self.evaluate(program, Some(trace), |_, result| result)
    }

    // Finish within the same lease. Returning this future directly also
    // avoids copying a large interpreter future onto the native stack.
    async fn evaluate<B, T, V>(
        &self,
        program: &TopLevel<B>,
        mut trace: Option<&mut ExceptionTrace<'_>>,
        complete: impl FnOnce(
            &mut Budget,
            Result<Value, ExecutionError<H::Error>>,
        ) -> Result<T, ExecutionError<H::Error, V>>
        + Send,
    ) -> Result<T, ExecutionError<H::Error, V>>
    where
        B: AsRef<[u8]> + Sync,
    {
        // Keep the owned realm in the future through publication. Moving it
        // out of the option enlarges the unoptimized poll stack frame.
        let Some(ref mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        pin!(state.execution.budget.enter(self.host)).await?;
        program.admit(self.host, &mut state.execution.budget)?;
        let Some(ref root) = program.borrowed() else {
            return Err(Fault::Capacity.into());
        };
        let entry = match root.options().goal {
            TopLevelGoal::Script => Entry::Script(root),
            TopLevelGoal::Module => {
                Entry::Module(pin!(self.standalone(&mut state.execution, root, changes)).await?)
            }
        };
        let result = pin!(self.drive_traced(
            &mut state.execution,
            ActiveGraph::Realm(&mut state.modules),
            entry,
            changes,
            trace.as_deref_mut()
        ))
        .await;
        let result = pin!(self.finish(lease, result)).await;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        if let Some(trace) = trace {
            trace.visible = matches!(result, Err(ExecutionError::Exception(_)));
        }
        complete(&mut state.execution.budget, result)
    }

    /// Retain an asynchronous module's evaluation promise for a guest call.
    pub async fn execute_module_value<B, L>(
        &self,
        root: ModuleKey,
        programs: &[TopLevel<B>],
        loader: &L,
    ) -> Result<ValueHandle, ModuleError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        pin!(self.module_value(root, programs, loader)).await
    }

    /// Link an explicitly authorized graph of source-text modules. Bindings
    /// are local to this call unless the loader grants shared identities.
    /// Reusing an identity requires identical code and dependency grants.
    /// A synchronous graph succeeds with undefined. An asynchronous graph
    /// returns its evaluation promise. Advance jobs and check `promise_result`
    /// for fulfillment or rejection, even when the job queue is empty.
    pub async fn execute_module<B, L>(
        &self,
        root: ModuleKey,
        programs: &[TopLevel<B>],
        loader: &L,
    ) -> Result<Value, ModuleError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        Ok(pin!(self.module_value(root, programs, loader)).await?.raw())
    }

    async fn module_value<B, L>(
        &self,
        root: ModuleKey,
        programs: &[TopLevel<B>],
        loader: &L,
    ) -> Result<ValueHandle, ModuleError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy.into());
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.execution.budget.enter(self.host).await?;
        let host = self.host;
        let mut storage = Scratch::empty();
        let linked = pin!(self.link_modules(
            state,
            Graph::Entry(root, programs, loader),
            changes,
            &mut storage
        ))
        .await;
        let modules = match linked {
            Ok(modules) => modules,
            Err(LinkError::Guest(failure)) => {
                drop(storage);
                pin!(state.execution.budget.charge_fuel(host, 0)).await?;
                return Err(ModuleError::Link(failure));
            }
            Err(LinkError::Fault(error)) => return Err(error.into()),
        };
        let result = pin!(self.evaluate_modules(state, modules, changes)).await;
        storage.finish(&mut state.execution.budget)?;
        let result = pin!(self.finish(&mut lease, result)).await?;
        Ok(self.capture(result)?)
    }

    /// Both entry points use the same postorder, including abrupt completion
    /// and release of the link scratch before publishing guest results.
    async fn evaluate_modules(
        &self,
        state: &mut State<H>,
        mut modules: Evaluation<'_>,
        changes: &Changes,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let host = self.host;
        let linked = modules.linked().is_some();
        pin!(state.modules.register(
            host,
            &mut state.execution.budget,
            &state.execution.programs,
            &modules
        ))
        .await?;
        let mut result = Ok(Value::Undefined);
        while let Some((key, instance)) = modules.next_module(host, &mut state.execution.budget)? {
            if linked {
                let dependency = instance.code() != modules.entry().code();
                let cycle = modules.cycle(key)?;
                result = pin!(self.visit_module(state, instance, cycle, dependency, changes)).await;
            } else {
                result = pin!(self.drive(
                    &mut state.execution,
                    // Even an unregistered graph retains instances in link scratch.
                    ActiveGraph::Nested(state.modules.nested_jobs()),
                    Entry::Module(instance),
                    changes
                ))
                .await;
            }
            if let Err(error) = &result {
                if linked && let ExecutionError::Exception(reason) = error {
                    self.reject_ancestors(state, &modules, key, reason.raw())?;
                }
                break;
            }
        }
        result
    }

    /// Keep abrupt completion and its visit records off the guest poll stack.
    fn reject_ancestors(
        &self,
        state: &mut State<H>,
        modules: &Evaluation<'_>,
        key: ModuleKey,
        reason: Value,
    ) -> Result<(), Fault<H::Error>> {
        let host = self.host;
        // An abrupt DFS exit also fails intermediate cycle
        // roots. Unvisited siblings remain available for import.
        let mut parent = modules.node(key)?.parent;
        while let Some(key) = parent {
            state.execution.budget.charge(host, Resource::Fuel, 1)?;
            let node = modules.node(key)?;
            parent = node.parent;
            let code = node.code;
            if let Some(visit) = state.modules.begin(
                host,
                &mut state.execution.budget,
                code,
                modules.cycle(key)?,
                parent.is_some(),
            )? {
                // The same exception is already propagating out of this walk.
                let _exception = visit.started(
                    host,
                    &mut state.execution.budget,
                    &mut state.execution.programs,
                    Outcome::Failed(reason),
                )?;
            }
        }
        Ok(())
    }

    /// Siblings start in DFS order. Only modules with pending dependencies
    /// defer their bodies. A back edge in the same cycle is never a wait.
    async fn visit_module(
        &self,
        state: &mut State<H>,
        instance: Instance,
        cycle: CodeId,
        dependency: bool,
        changes: &Changes,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let host = self.host;
        let code = instance.code();
        let State {
            modules,
            execution: state,
        } = state;
        let Some(visit) = modules.begin(host, &mut state.budget, code, cycle, dependency)? else {
            let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
            return match modules.prior(
                host,
                &mut state.budget,
                code,
                heap,
                &state.environments,
                dependency,
            )? {
                Prior::Throw(reason) => Err(ExecutionError::Exception(self.capture(reason)?)),
                Prior::Return(id) => Ok(id.map_or(Value::Undefined, Value::Object)),
            };
        };
        let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
        let readiness = visit.dependencies(host, &mut state.budget, heap, &state.environments)?;
        let outcome = match readiness {
            Readiness::Waiting => {
                let id = pin!(jillclimb_module_state::defer(
                    host,
                    &mut state.budget,
                    heap,
                    &mut state.environments,
                    instance
                ))
                .await?;
                Outcome::Waiting(id)
            }
            Readiness::Rejected(reason) => Outcome::Failed(reason),
            Readiness::Ready => {
                match pin!(self.drive(
                    state,
                    ActiveGraph::Nested(visit.nested_jobs()),
                    Entry::Module(instance),
                    changes
                ))
                .await
                {
                    Ok(Value::Object(id)) => Outcome::Running(id),
                    Ok(Value::Undefined) => Outcome::Done,
                    Ok(_) => return Err(Fault::InvalidState.into()),
                    Err(ExecutionError::Exception(reason)) => Outcome::Failed(reason.raw()),
                    Err(error) => return Err(error),
                }
            }
        };
        match visit.started(host, &mut state.budget, &mut state.programs, outcome)? {
            Ok(value) => Ok(value),
            Err(reason) => Err(ExecutionError::Exception(self.capture(reason)?)),
        }
    }

    /// The dependency's completion reaction releases ready parents in the
    /// same turn. A parent's own await can still suspend independently.
    async fn advance_modules(
        &self,
        state: &mut State<H>,
        changes: &Changes,
    ) -> Result<(), ExecutionError<H::Error>> {
        let host = self.host;
        let State {
            modules,
            execution: state,
        } = state;
        let mut scan = modules.scan();
        while let Some(active) = scan.next(host, &mut state.budget)? {
            let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
            let completion =
                match active.advance(host, &mut state.budget, heap, &state.environments)? {
                    Release::Continue => continue,
                    Release::Complete(completion) => completion,
                    Release::Ready(ready) => {
                        let instance = Instance::existing(
                            host,
                            &mut state.budget,
                            heap,
                            &state.environments,
                            &state.programs,
                            ready.code(),
                        )?;
                        let outcome = pin!(self.drive(
                            state,
                            ActiveGraph::Nested(None),
                            Entry::Module(instance),
                            changes
                        ))
                        .await;
                        match outcome {
                            Ok(Value::Object(top)) => {
                                ready.running(host, &mut state.budget, top)?;
                                continue;
                            }
                            Ok(Value::Undefined) => ready.synchronous(Ok(())),
                            Ok(_) => return Err(Fault::InvalidState.into()),
                            Err(ExecutionError::Exception(reason)) => {
                                ready.synchronous(Err(reason.raw()))
                            }
                            Err(error) => return Err(error),
                        }
                    }
                };
            let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
            pin!(completion.settle(
                host,
                &mut state.budget,
                heap,
                &state.environments,
                &mut state.jobs
            ))
            .await?;
        }
        Ok(())
    }

    async fn link_modules<'s, B, L>(
        &self,
        state: &mut State<H>,
        graph: Graph<'_, B, L>,
        changes: &Changes,
        storage: &'s mut Scratch<L::ModuleBuffer>,
    ) -> Result<Evaluation<'s>, LinkError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let host = self.host;
        let (budget, setup) = state.execution.budget.authorize_setup();
        let heap = &mut state.execution.heap;
        pin!(graph.link(
            host,
            budget,
            &mut state.execution.environments,
            &mut state.execution.programs,
            storage,
            async move |memory| {
                changes.mark();
                pin!(self.heap(memory, &setup, heap)).await
            },
        ))
        .await
    }

    /// Invoke a guest function without relying on the lifetime of its program.
    /// Check every handle before entering the realm or charging for guest work.
    pub async fn call(
        &self,
        callee: ObjectHandle,
        receiver: ValueHandle,
        args: &[ValueHandle],
    ) -> Result<ValueHandle, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let owner = self.epoch()?;
        let callee = self.local_object(callee)?;
        let receiver = jillclimb_host_value::resolve(owner, receiver).ok_or(Fault::InvalidState)?;
        let args = Inputs::new(owner, args).ok_or(Fault::InvalidState)?;
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        self.roots.check_account(&state.execution.budget)?;
        state.execution.budget.enter(self.host).await?;
        let host = self.host;
        state.execution.budget.check(host)?;
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        heap.kind(callee)?;
        jillclimb_extension::check_inputs(
            host,
            &mut state.execution.budget,
            heap,
            &state.execution.integers,
            receiver,
            args.iter(),
        )?;
        let call = Invocation {
            callee,
            receiver,
            new_target: None,
            destination: None,
        };
        let entry = Entry::Call(call, Arguments::Host(args));
        let result = pin!(self.drive(
            &mut state.execution,
            ActiveGraph::Realm(&mut state.modules),
            entry,
            changes
        ))
        .await;
        let value = pin!(self.finish(&mut lease, result)).await?;
        Ok(self.capture(value)?)
    }

    /// Resolve a rooted callee and reject expired inputs at invocation.
    pub async fn call_object(
        &self,
        callee: &OwnedObject<'_>,
        receiver: ValueHandle,
        args: &[ValueHandle],
    ) -> Result<ValueHandle, ExecutionError<H::Error>> {
        pin!(self.call(self.object_handle(callee)?, receiver, args)).await
    }

    /// Resolve all owned inputs under the execution lease and retain either
    /// completion before another operation can move the heap.
    pub async fn call_owned(
        &self,
        callee: &OwnedValue<'_>,
        receiver: Option<&OwnedValue<'_>>,
        args: &[&OwnedValue<'_>],
    ) -> Result<OwnedValue<'_>, ExecutionError<H::Error, OwnedValue<'_>>> {
        let mut lease = WriteLease::new(self).ok_or(ExecutionError::Busy)?;
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let Value::Object(callee) = self.roots.local(callee).map_err(Fault::widen)? else {
            return Err(Fault::InvalidState.into());
        };
        let receiver = receiver
            .map(|v| self.roots.local(v))
            .transpose()
            .map_err(Fault::widen)?
            .unwrap_or(Value::Undefined);
        let bytes = args
            .len()
            .checked_mul(size_of::<Value>())
            .ok_or(Fault::Overflow)?;
        let mut inputs = None;
        if !args.is_empty() {
            let (mut buffer, guard) =
                pin!(state.execution.budget.storage(self.host, args.len(), || {
                    self.host.register_provider().registers(args.len())
                }))
                .await
                .map_err(|e| e.map_host(Into::into))?;
            for (i, v) in args.iter().enumerate() {
                *buffer.as_mut().get_mut(i).ok_or(Fault::Capacity)? =
                    self.roots.local(v).map_err(Fault::widen)?;
            }
            inputs = Some(buffer);
            guard.keep();
            changes.mark();
        }
        let values = inputs.as_ref().map_or(&[][..], AsRef::as_ref);
        if values.len() != args.len() {
            return Err(Fault::Capacity.into());
        }
        for (index, input) in args.iter().enumerate() {
            let expected = self.roots.local(input).map_err(Fault::widen)?;
            if !values
                .get(index)
                .ok_or(Fault::Capacity)?
                .same_value(expected)
            {
                return Err(Fault::InvalidState.into());
            }
        }
        state.execution.budget.enter(self.host).await?;
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        heap.kind(callee)?;
        jillclimb_extension::check_inputs(
            self.host,
            &mut state.execution.budget,
            heap,
            &state.execution.integers,
            receiver,
            values.iter().copied(),
        )?;
        let invocation = Invocation {
            callee,
            receiver,
            new_target: None,
            destination: None,
        };
        let result = pin!(self.drive(
            &mut state.execution,
            ActiveGraph::Realm(&mut state.modules),
            Entry::Call(invocation, Arguments::Values(values)),
            changes
        ))
        .await;
        drop(inputs);
        state.execution.budget.release(live::MemoryBytes, bytes)?;
        let result = pin!(self.finish(&mut lease, result)).await;
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        self.own_result(&mut state.execution.budget, result)
    }

    /// Poll the earliest atomic timeout once, using the executing host's
    /// UTC clock. Ties follow registration order. A due wait resolves to
    /// "timed-out" and its reactions enter the usual Promise job queue.
    pub async fn poll_timeout(&self) -> Result<Timeout, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let host = self.host;
        lease.inspect().map_err(Stop::fault)?;
        loop {
            let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
            let Some(heap) = state.execution.heap.as_mut() else {
                return Ok(Timeout::Idle);
            };
            let cx = jillclimb_atomics_wait::Context {
                host,
                budget: &mut state.execution.budget,
                heap,
                buffers: &state.execution.buffers,
                agent: self.agent.as_ref(),
            };
            let ready = match pin!(jillclimb_atomics_wait::poll(cx)).await? {
                NextTimeout::Idle => return Ok(Timeout::Idle),
                NextTimeout::PendingAt(at) => return Ok(Timeout::PendingAt(at)),
                NextTimeout::Due(ready) => ready,
            };
            let resolution = pin!(ready.consume(changes)).await?;
            if let Some(resolution) = resolution {
                pin!(self.deliver(state, changes, resolution)).await?;
                pin!(self.finish(&mut lease, Ok(Value::Undefined))).await?;
                return Ok(Timeout::Fired);
            }
            state.execution.budget.charge_fuel(host, 0).await?;
            lease.publish().map_err(Stop::fault)?;
            // A remote notification won during suspension. Its timer
            // is no longer eligible. Look for the next deadline.
        }
    }

    async fn deliver(
        &self,
        state: &mut State<H>,
        changes: &Changes,
        resolution: jillclimb_atomics_wait::Resolution,
    ) -> Result<(), ExecutionError<H::Error>> {
        let (callee, message) = resolution.into_call();
        let call = Invocation {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            destination: None,
        };
        let args = [Value::String(message)];
        let result = pin!(self.drive(
            &mut state.execution,
            ActiveGraph::Realm(&mut state.modules),
            Entry::Call(call, Arguments::Values(&args)),
            changes
        ))
        .await?;
        if result != Value::Undefined {
            return Err(Fault::InvalidState.into());
        }
        Ok(())
    }

    /// Inspect a dynamic load only if it is at the head of the job queue.
    /// The loader must still authorize the actual request when it runs.
    pub fn pending_module<T>(
        &self,
        read: impl FnOnce(DynamicRequest<'_>) -> T,
    ) -> Result<Option<T>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.inspect().map_err(Stop::fault)?;
        let Some(pending) =
            jillclimb_module_jobs::pending(&state.execution.jobs, self.imports.as_ref())?
        else {
            return Ok(None);
        };
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        let request = jillclimb_module_jobs::request(
            &state.execution.programs,
            heap,
            &state.execution.budget,
            &pending,
        )?;
        let result = read(request);
        lease.inspect().map_err(Stop::fault)?;
        Ok(Some(result))
    }

    /// Authorize and execute one dynamic load at the head of the FIFO.
    /// Returns false if the next job is an ordinary reaction or absent.
    /// In that case, try [`Self::run_next_job`] to advance the queue.
    /// Guest load and evaluation errors reject the original import promise.
    pub async fn run_next_module_job<B, L>(
        &self,
        programs: &[TopLevel<B>],
        loader: &L,
    ) -> Result<bool, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let mut lease = WriteLease::new(self);
        let Some(lease) = lease.as_mut() else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.execution.budget.check(host)?;
        let Some(pending) =
            jillclimb_module_jobs::pending(&state.execution.jobs, self.imports.as_ref())?
        else {
            return Ok(false);
        };
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        pin!(state.execution.budget.enter(host)).await?;
        let import = pending.import();
        let resolved = pin!(jillclimb_module_jobs::resolve(
            host,
            &mut state.execution.budget,
            jillclimb_module_jobs::Registry {
                programs: &state.execution.programs,
                modules: &state.modules
            },
            heap,
            pending,
            programs,
            loader
        ))
        .await?;
        // The pending request borrows this queue through resolution.
        // Carry its exact selection across subsequent mutable linking.
        let selected = state.execution.jobs.select()?.ok_or(Fault::InvalidState)?;
        if selected.job() != jillclimb_jobs::Job::Import(import) {
            return Err(Fault::InvalidState.into());
        }
        let receipt = selected.dispatch().ok_or(Fault::InvalidState)?;
        let mut storage = Scratch::empty();
        let action = match resolved {
            Dispatch::Cached(result) => Dispatch::Cached(result),
            Dispatch::Reject(failure) => Dispatch::Reject(failure),
            Dispatch::Load(root) => {
                let linked =
                    pin!(self.link_modules(state, Graph::Import(root), changes, &mut storage))
                        .await;
                match linked {
                    Ok(modules) => Dispatch::Load(modules),
                    Err(LinkError::Guest(failure)) => {
                        storage = Scratch::empty();
                        Dispatch::Reject(failure)
                    }
                    Err(LinkError::Fault(error)) => return Err(error.into()),
                }
            }
        };
        changes.mark();
        state
            .execution
            .heap
            .as_ref()
            .ok_or(Fault::InvalidState)?
            .dispatch_job(
                host,
                &mut state.execution.budget,
                &mut state.execution.jobs,
                receipt,
            )?;
        let result = match action {
            Dispatch::Cached(authorized) => authorized.prior(
                host,
                &mut state.execution.budget,
                state.execution.heap.as_ref().ok_or(Fault::InvalidState)?,
                &state.execution.environments,
            )?,
            Dispatch::Reject(failure) => {
                let heap = state.execution.heap.as_mut().ok_or(Fault::InvalidState)?;
                Err(pin!(jillclimb_module_jobs::reject(
                    host,
                    &mut state.execution.budget,
                    heap,
                    programs,
                    failure,
                    import.name.specifier
                ))
                .await?)
            }
            Dispatch::Load(modules) => {
                let target = ImportedModule::new(&state.execution, &modules)?;
                let completion = pin!(self.evaluate_modules(state, modules, changes)).await;
                storage.finish(&mut state.execution.budget)?;
                target.finish(host, &mut state.execution, import, completion)?
            }
        };
        let heap = state.execution.heap.as_mut().ok_or(Fault::InvalidState)?;
        pin!(jillclimb_module_jobs::deliver(
            host,
            &mut state.execution.budget,
            heap,
            &mut state.execution.jobs,
            import.promise,
            result
        ))
        .await?;
        // The queued delivery now roots every value retained across collection.
        pin!(self.finish(lease, Ok(Value::Undefined)))
            .await
            .map(|_| true)
    }

    /// Observe a realm-local Promise without invoking guest methods or
    /// advancing any jobs. Pending returns None. Rejection returns the
    /// original guest exception. An async module fulfills with undefined.
    pub fn promise_result(
        &self,
        object: ObjectHandle,
    ) -> Result<Option<ValueHandle>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(self) else {
            return Err(ExecutionError::Busy);
        };
        let object = self.local_object(object)?;
        let state = lease.inspect().map_err(Stop::fault)?;
        let heap = state.execution.heap.as_ref().ok_or(Fault::InvalidState)?;
        let ObjectKind::Promise(promise) = heap.kind(object)? else {
            return Err(Fault::InvalidState.into());
        };
        lease.inspect().map_err(Stop::fault)?;
        match promise.result() {
            None => Ok(None),
            Some(Settlement::Fulfilled(value)) => Ok(Some(self.capture(value)?)),
            Some(Settlement::Rejected(reason)) => {
                Err(ExecutionError::Exception(self.capture(reason)?))
            }
        }
    }

    /// Run one ready Promise job or, when none is ready, deliver one
    /// remote notification. Returns false when neither is available.
    /// The embedder chooses when to advance this realm's job queue.
    ///
    /// If the next job needs a call and none fits the host's language
    /// call limit, returns [`ExecutionError::JobCallLimit`]. The job
    /// stays at the head of the queue and the realm remains usable.
    pub async fn run_next_job(&self) -> Result<bool, ExecutionError<H::Error>> {
        // Borrow the realm in place to avoid a second copy on the native job stack.
        let mut lease = WriteLease::new(self);
        let Some(lease) = lease.as_mut() else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, changes)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        if let Err(stop) = state.execution.budget.poll(self.host) {
            return Err(ExecutionError::Fault(stop.fault()));
        }
        if !state.local_job()? {
            let delivered = pin!(self.remote_job(state, changes)).await?;
            if delivered {
                pin!(self.finish(lease, Ok(Value::Undefined))).await?;
            }
            return Ok(delivered);
        }
        pin!(state.execution.budget.enter(self.host)).await?;
        let result = pin!(self.drive(
            &mut state.execution,
            ActiveGraph::Realm(&mut state.modules),
            Entry::Job,
            changes
        ))
        .await;
        if result.is_ok() {
            pin!(self.advance_modules(state, changes)).await?;
        }
        pin!(self.finish(lease, result)).await.map(|_| true)
    }

    async fn finish(
        &self,
        lease: &mut WriteLease<'_, State<H>, H::Lock<Slot<State<H>>>>,
        result: Result<Value, ExecutionError<H::Error>>,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let e = &mut state.execution;
        let mut result = result;
        if matches!(result, Ok(_) | Err(ExecutionError::Exception(_)))
            && gc_pressure(
                e.heap.as_deref(),
                &e.integers,
                &e.environments,
                &e.collections,
                &e.budget,
            )
            .map_err(Fault::widen)?
                >= e.gc_threshold
            && self.can_collect(&e.suspensions, &mut e.budget)?
        {
            let (mut value, thrown) = match result {
                Ok(value) => (value, false),
                Err(ExecutionError::Exception(value)) => (value.raw(), true),
                Err(other) => return Err(other),
            };
            let (mut stores, budget) = state.collector();
            pin!(stores.automatic(self, Boundary::Idle(budget, &mut value), changes)).await?;
            result = if thrown {
                Err(ExecutionError::Exception(self.capture(value)?))
            } else {
                Ok(value)
            };
        }
        // Destruction of any temporary host-owned buffers may signal
        // cancellation. Check once more before exposing guest state.
        if matches!(result, Ok(_) | Err(ExecutionError::Exception(_))) {
            let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
            state.execution.budget.charge_fuel(self.host, 0).await?;
            lease.publish().map_err(Stop::fault)?;
        }
        result
    }

    /// Keep the remote wake and delivery poll frames out of ordinary job
    /// execution, which can reach deep property and guest dispatch paths.
    async fn remote_job(
        &self,
        state: &mut State<H>,
        changes: &Changes,
    ) -> Result<bool, ExecutionError<H::Error>> {
        let Some(agent) = self.agent.as_ref() else {
            return Ok(false);
        };
        let ready = pin!(jillclimb_atomics_wait::Ready::remote(
            self.host,
            &mut state.execution.budget,
            state.execution.heap.as_deref_mut(),
            &state.execution.buffers,
            agent,
        ))
        .await?;
        let Some(ready) = ready else {
            return Ok(false);
        };
        let resolution = pin!(ready.consume(changes))
            .await?
            .ok_or(Fault::InvalidState)?;
        pin!(self.deliver(state, changes, resolution)).await?;
        Ok(true)
    }

    // Keep module allocation and instantiation off the interpreter's
    // native dispatch stack, including for ordinary scripts.
    async fn standalone(
        &self,
        execution: &mut Execution<H>,
        root: &Program<&[u8]>,
        changes: &Changes,
    ) -> Result<Instance, Fault<H::Error>> {
        jillclimb_modules::standalone(self.host, &mut execution.budget, root)?;
        let code = pin!(jillclimb_modules::retain(
            self.host,
            &mut execution.budget,
            &mut execution.programs,
            root
        ))
        .await?;
        changes.mark();
        let (budget, setup) = execution.budget.authorize_setup();
        let heap = pin!(self.heap(budget, &setup, &mut execution.heap)).await?;
        pin!(Instance::instantiate(
            self.host,
            &mut execution.budget,
            heap,
            &mut execution.environments,
            &mut execution.programs,
            code,
        ))
        .await
    }

    fn drive(
        &self,
        state: &mut Execution<H>,
        graph: ActiveGraph<'_, H>,
        entry: Entry<'_>,
        changes: &Changes,
    ) -> impl Future<Output = Result<Value, ExecutionError<H::Error>>> + Send {
        self.drive_traced(state, graph, entry, changes, None)
    }

    async fn drive_traced(
        &self,
        state: &mut Execution<H>,
        mut graph: ActiveGraph<'_, H>,
        mut entry: Entry<'_>,
        changes: &Changes,
        mut trace: Option<&mut ExceptionTrace<'_>>,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let host = self.host;
        let root = if let Entry::Script(program) = entry {
            Some(program)
        } else {
            None
        };
        let memory = root.map_or(0, Program::byte_len);
        pin!(state.budget.memory(host, memory))
            .await
            .map_err(jillclimb_policy::Stop::fault)?;
        let (budget, setup) = state.budget.authorize_setup();
        let mut code = budget.reserve(host, live::MemoryBytes, memory)?;
        let mut json = jillclimb_json_builtin::WorkScope::new(&mut code);
        let (budget, work) = json.split();
        let mut capturing = state.jobs.capture()?;
        let mut stores = Stores {
            setup,
            roots: &self.roots,
            epochs: &self.epochs,
            gc_threshold: &mut state.gc_threshold,
            suspensions: &mut state.suspensions,
            heap: &mut state.heap,
            environments: &mut state.environments,
            programs: &mut state.programs,
            jobs: capturing.jobs(),
            integers: &mut state.integers,
            buffers: &mut state.buffers,
            agent: self.agent.as_ref(),
            collections: &mut state.collections,
            json: work,
        };
        let mut stack = Stack::<H, Activation>::new(budget);
        let mut staged = Pending::new();
        let mut next = match pin!(entry.start(host, &mut stack, &mut stores, changes)).await {
            Ok(None) => return Err(ExecutionError::JobCallLimit),
            Ok(Some(flow)) => Ok(flow),
            Err(fault) => Err(fault),
        };
        let fault = loop {
            let flow = match core::mem::replace(&mut next, Err(Fault::InvalidState)) {
                Ok(flow) => flow,
                Err(fault) => break fault,
            };
            // Dispatch finishes the same invocation. Do not introduce
            // another credit or cancellation poll after entering the frame.
            if !matches!(flow, Flow::Call(CallAction::Dispatch(..))) {
                if let Err(stop) = pin!(stack.budget().fuel(host, 0)).await {
                    break stop.fault();
                }
                if let Err(fault) = stack.budget().check(host) {
                    break fault;
                }
            }
            // A loader walk retains private indices outside the realm tables.
            let mut can_collect = false;
            if matches!(flow, Flow::Run)
                && staged.is_empty()
                && let ActiveGraph::Realm(modules) = &mut graph
            {
                can_collect = match stores.collection_due(stack.budget()) {
                    Ok(false) => true,
                    Ok(true) => match pin!(
                        stores.collect_guest(self, &mut stack, &mut entry, modules, changes)
                    )
                    .await
                    {
                        Ok(collected) => collected,
                        Err(fault) => break fault,
                    },
                    Err(fault) => break fault,
                };
            }
            // Dispatch and suspension can pop the issuing frame. Transparent
            // native calls leave their defining caller on the stack.
            let source = stack.active_context().and_then(Activation::source);
            // One pending dispatch result avoids duplicating large temporaries
            // for each handler in an unoptimized native frame.
            macro_rules! dispatch {
                ($handler:expr) => {
                    pin!(jillclimb_call::map_into(
                        pin!($handler),
                        core::convert::identity,
                        &mut next
                    ))
                    .await
                };
            }
            match flow {
                Flow::Run => {
                    dispatch!(self.guest(&mut stack, root, &mut stores, changes, can_collect))
                }
                Flow::Call(action) => {
                    let nested_jobs = match &graph {
                        ActiveGraph::Realm(modules) => modules.nested_jobs(),
                        ActiveGraph::Nested(jobs) => *jobs,
                    };
                    dispatch!(stores.call(host, &mut stack, nested_jobs, changes, action))
                }
                Flow::Async(action) => {
                    // A rejection (including async generator completion) ends
                    // synchronous propagation into the caller.
                    if let Some(trace) = trace.as_deref_mut()
                        && trace.cleanup.is_none()
                    {
                        trace.clear();
                    }
                    changes.mark();
                    let mut functions = jillclimb_vm_async::Functions {
                        host,
                        heap: match stores.heap.as_mut() {
                            Some(heap) => heap,
                            None => break Fault::InvalidState,
                        },
                        jobs: stores.jobs,
                        programs: stores.programs,
                        suspensions: stores.suspensions,
                    };
                    dispatch!(functions.run(&mut stack, action))
                }
                Flow::Generator(action) => {
                    changes.mark();
                    let mut generators = jillclimb_vm_generator::Generators {
                        host,
                        heap: match stores.heap.as_mut() {
                            Some(heap) => heap,
                            None => break Fault::InvalidState,
                        },
                        programs: stores.programs,
                        suspensions: stores.suspensions,
                    };
                    dispatch!(generators.run(&mut stack, action))
                }
                Flow::Dynamic(call) => {
                    let Some(heap) = stores.heap.as_mut() else {
                        break Fault::InvalidState;
                    };
                    changes.mark();
                    let code = jillclimb_vm_call::DynamicCode {
                        root,
                        programs: stores.programs,
                        staged: &mut staged,
                    };
                    dispatch!(call.run(host, &mut stack, heap, stores.environments, code))
                }
                Flow::Error(error) => {
                    dispatch!(self.throw(
                        stack.budget(),
                        &stores.setup,
                        stores.heap,
                        changes,
                        error
                    ))
                }
                Flow::Complete(dst, result) => {
                    if stack.is_empty() {
                        return entry.finish(host, stack.budget(), &mut stores, &staged, result);
                    }
                    // While IteratorClose owns the throw, no nested
                    // completion can replace its trace.
                    let capture = trace.as_deref_mut().filter(|t| match t.cleanup {
                        Some(depth) => depth == stack.depth(),
                        None => result.is_err(),
                    });
                    dispatch!(stores.resume(host, &mut stack, root, dst, result, capture))
                }
            };
            if next.is_ok()
                && stores.jobs.needs_source()
                && let Err(fault) = pin!(jillclimb_vm_call::ActiveSource::publish(
                    source,
                    host,
                    &mut stack,
                    root,
                    stores.programs,
                    stores.jobs
                ))
                .await
            {
                break fault;
            }
        };
        Err(ExecutionError::Fault(fault))
    }

    async fn throw(
        &self,
        budget: &mut Budget,
        setup: &SetupAuthority<'_>,
        heap: &mut Option<OwnedHeap<H>>,
        changes: &Changes,
        error: GuestError,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let heap = pin!(self.heap(budget, setup, heap)).await?;
        changes.mark();
        let value = match error {
            GuestError::Kind(kind) => {
                pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?
            }
            GuestError::Type(message) => {
                let diagnostic = jillclimb_error_object::Diagnostic::Type(message);
                Value::Object(pin!(diagnostic.create(host, budget, heap)).await?)
            }
            GuestError::StackOverflow => {
                let diagnostic =
                    jillclimb_error_object::Diagnostic::Range("call depth limit reached");
                Value::Object(pin!(diagnostic.create(host, budget, heap)).await?)
            }
        };
        Ok(Flow::Complete(None, Err(value)))
    }

    async fn guest(
        &self,
        stack: &mut Stack<'_, H, Activation>,
        root: Option<&Program<&[u8]>>,
        stores: &mut Stores<'_, H>,
        changes: &Changes,
        can_collect: bool,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        if let Some(heap) = stores.heap.as_mut() {
            stack.top()?.context.activate(heap, stores.environments)?;
        }
        loop {
            if can_collect && stores.collection_due(stack.budget())? {
                return Ok(Flow::Run);
            }
            let Stores {
                setup,
                programs,
                heap,
                environments,
                integers,
                buffers,
                jobs,
                ..
            } = stores;
            let View {
                budget,
                context,
                registers: slots,
                arguments,
            } = stack.top()?;
            let arguments = arguments.values();
            let Activation::Guest(context) = context else {
                return Err(Fault::InvalidState);
            };
            if let Err(stop) = pin!(budget.fuel(host, 1)).await {
                return Err(stop.fault());
            }
            let program = current(root, programs, context)?;
            let instruction = program.instruction(context.pc).ok_or(Fault::InvalidState)?;
            if !jillclimb_tail_call::keeps_scope_private(&instruction) {
                if jillclimb_tail_call::local_until_return(&instruction) {
                    environments.expose_call();
                } else {
                    environments.retain_scopes();
                }
            }
            // Match the selected action directly to keep a second copy
            // of this large result off the poll stack.
            let action =
                match Action::select(instruction, slots, arguments, &program, heap.as_deref()) {
                    Ok(action) => action,
                    Err(error) => return Err(error),
                };
            let step = match action {
                Action::Direct(step) => step.into(),
                Action::SuperCall(op) => return Ok(Flow::Call(CallAction::Super(op))),
                Action::ImportMeta(dst) => {
                    let (Some(code), Some(heap)) = (context.code, heap.as_mut()) else {
                        return Err(Fault::InvalidState);
                    };
                    changes.mark();
                    let object = pin!(programs.import_meta(host, budget, heap, code)).await?;
                    Step::Write(dst, Value::Object(object))
                }
                Action::Park => return Ok(Flow::Generator(Generator::Park)),
                Action::Await(value) => {
                    if !matches!(
                        context.returns,
                        FrameReturn::Async(_) | FrameReturn::AsyncGenerator(_)
                    ) {
                        return Err(Fault::InvalidState);
                    }
                    return Ok(Flow::Async(Async::Value(value)));
                }
                Action::Enter(scope) => {
                    pin!(scope.enter(host, budget, environments, context, &program)).await?;
                    changes.mark();
                    Step::Next
                }
                Action::Leave => {
                    context.leave(environments)?;
                    Step::Next
                }
                Action::Access(access) => {
                    let heap = match pin!(self.heap(budget, setup, heap)).await {
                        Ok(heap) => heap,
                        Err(error) => return Err(error),
                    };
                    changes.mark();
                    // Share one large access result across all four handlers
                    // before extracting the instruction step.
                    let result = match access {
                        Access::Property(source) => {
                            match source.resolve(host, budget, heap, programs) {
                                Ok(Some(op)) => {
                                    pin!(op.run(host, budget, heap, integers, buffers)).await
                                }
                                Ok(None) => Ok(Step::Error(ErrorKind::Type)),
                                Err(error) => return Err(error),
                            }
                        }
                        Access::Expression(dst, op) => {
                            pin!(op.run(host, budget, heap, integers, dst)).await
                        }
                        // A resolved name can still invoke the full property path.
                        // It needs only the current program and lexical bindings.
                        Access::Binding(op) => {
                            let bindings = Bindings {
                                host,
                                budget,
                                heap,
                                env: environments,
                                scope: context.current,
                            };
                            pin!(op.run(bindings, &program, context, programs)).await
                        }
                        Access::Heap(op) => {
                            // Closures, templates and allowed import calls share
                            // the executing script's realm-local code identity.
                            if matches!(
                                instruction,
                                Instruction::Closure { .. }
                                    | Instruction::NamedClosure { .. }
                                    | Instruction::DerivedClosure { .. }
                                    | Instruction::DefineMethod { .. }
                                    | Instruction::Template { .. }
                            ) || (matches!(instruction, Instruction::ImportCall { .. })
                                && self.imports.is_some())
                            {
                                // Adapter installation and enqueuing an earlier job can
                                // retain code before its first heap-local reference.
                                if context.code.is_none() {
                                    let original = root.ok_or(Fault::InvalidState)?;
                                    context.code =
                                        Some(pin!(programs.retain(host, budget, original)).await?);
                                }
                                programs.link_heap(budget, heap)?;
                            }
                            let program = current(root, programs, context)?;
                            let bindings = Bindings {
                                host,
                                budget,
                                heap,
                                env: environments,
                                scope: context.current,
                            };
                            // Forward large results here and at the call and suspension
                            // exits below without extra copies on the native poll stack.
                            let code = jillclimb_vm_step::Code {
                                imports: self.imports.as_ref(),
                                active: &program,
                                retained: programs,
                                context,
                            };
                            pin!(op.run(bindings, code, arguments, integers, buffers, jobs)).await
                        }
                    };
                    match result {
                        Ok(step) => step,
                        Err(error) => return Err(error),
                    }
                }
            };
            if let Err(stop) = budget.poll(host) {
                return Err(stop.fault());
            }
            // Only ordinary completions advance after a successful register
            // write. Neither operation can produce a host error.
            let written: Result<(), Fault<Infallible>> = match step {
                Step::Next => Ok(()),
                Step::Write(dst, value) => write(slots, dst, value),
                Step::SaveReference(dst, name, target) => {
                    jillclimb_reference_slot::write(slots, dst, name, target)
                }
                Step::Jump(target) => {
                    context.pc = target;
                    continue;
                }
                Step::Error(kind) => return Ok(Flow::error(kind)),
                Step::Throw(reason) => return Ok(Flow::Complete(None, Err(reason))),
                Step::Return(value) => return finish_guest(host, stack, stores, Ok(value)),
                Step::Call(target, args) => {
                    return Flow::call(host, stack, heap.as_deref(), instruction, target, args);
                }
                Step::Suspend(dst, step) => {
                    let realm = environments.realm(context.base)?;
                    return pin!(jillclimb_vm_call::suspend(host, stack, realm, dst, step)).await;
                }
            };
            if let Err(fault) = written {
                return Err(fault.widen());
            }
            if let Err(fault) = context.advance() {
                return Err(fault.widen());
            }
        }
    }
}

/// A captured heap and its selected object from one realm. Neither is
/// available to the peer writer until the issuing host permits publication.
pub struct PeerCapture<'a, H: Runtime> {
    host: &'a H,
    header: Option<(CapturedCheckpoint, SavedObject)>,
}

impl<H: Runtime> PeerCapture<'_, H> {
    pub fn cancelled(&mut self) -> bool {
        if self.header.is_some() && self.host.cancelled() {
            self.header = None;
        }
        self.header.is_none()
    }

    pub fn finish(mut self) -> Result<(CapturedCheckpoint, SavedObject), Fault<H::Error>> {
        self.cancelled();
        self.header.ok_or(Fault::Cancelled)
    }
}

/// Where a script binding lives in the global environment record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlobalBinding {
    Mutable,
    Immutable,
    /// Includes global `var` and function declarations.
    Property,
}

/// Current unhandled native promises. The identity is local to the
/// observing realm and a later handler can change the result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnhandledRejections {
    None,
    One(ObjectHandle),
    Multiple,
}

/// An owned root with realm-local authority to bind a service.
#[derive(Debug, Eq, PartialEq)]
pub struct OwnedObject<'r>(OwnedValue<'r>);

impl<'r> OwnedObject<'r> {
    pub const fn as_value(&self) -> &OwnedValue<'r> {
        &self.0
    }

    pub const fn key(&self) -> RootKey {
        self.0.key()
    }
    pub const fn id(&self) -> HandleId {
        self.0.id()
    }
    /// Temporary raw slot. It can move during execution or a snapshot.
    pub fn get(&self) -> Result<ObjectId, Fault<Infallible>> {
        let Value::Object(id) = self.0.get()? else {
            return Err(Fault::InvalidState);
        };
        Ok(id)
    }
    pub fn try_clone(&self) -> Result<Self, Fault<Infallible>> {
        Ok(Self(self.0.try_clone()?))
    }
    pub fn persist(self) -> Result<RootKey, Fault<Infallible>> {
        jillclimb_host_roots::persist(self.0)
    }
}

enum SnapshotBlocker {
    ExternalWait,
    Disposal,
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Script(&'a Program<&'a [u8]>),
    Adapter(AdapterId),
    Module(Instance),
    Call(Invocation, Arguments<'a>),
    Job,
}

impl Entry<'_> {
    /// Keep initial frame setup separate from the dispatch loop.
    async fn start<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        stores: &mut Stores<'_, H>,
        changes: &Changes,
    ) -> Result<Option<Flow>, Fault<H::Error>>
    where
        H: Runtime,
    {
        let (cursor, registers) = match self {
            Self::Script(program) => (Cursor::script(), program.layout().registers),
            Self::Adapter(adapter) => {
                let mut cursor = Cursor::script();
                cursor.code = Some(adapter.code());
                cursor.origin = jillclimb_cursor::Origin::Adapter { replaced: None };
                let registers = stores.programs.borrowed(adapter.code())?.layout().registers;
                (cursor, registers)
            }
            Self::Module(instance) => {
                let cursor = instance.cursor();
                let registers = current(None, stores.programs, &cursor)?.layout().registers;
                (cursor, registers)
            }
            Self::Call(target, args) => {
                let mut calls = stores.calls(host).ok_or(Fault::InvalidState)?;
                changes.mark();
                return pin!(calls.start(stack, target, CallArgs::Ready(args)))
                    .await
                    .map(Some);
            }
            Self::Job => {
                let mut calls = stores.calls(host).ok_or(Fault::InvalidState)?;
                return pin!(calls.start_job(stack, || changes.mark())).await;
            }
        };
        let count = usize::try_from(registers).map_err(|_| Fault::Overflow)?;
        pin!(stack.push(
            host,
            Activation::Guest(cursor),
            count,
            Arguments::Values(&[])
        ))
        .await?;
        if let Self::Module(module) = self
            && module.has_tla()
        {
            let start = stores.environments.evaluation_target(
                stack.budget(),
                module.scope(),
                module.code(),
            )?;
            Ok(Some(Flow::Async(Async::Start(Some(start)))))
        } else {
            Ok(Some(Flow::Run))
        }
    }

    /// Complete the outermost frame after the dispatch stack is empty.
    /// Keep module settlement off the native stack while handlers run.
    fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        stores: &mut Stores<'_, H>,
        staged: &Pending<H>,
        result: Result<Value, Value>,
    ) -> Result<Value, ExecutionError<H::Error>>
    where
        H: Runtime,
    {
        if !staged.is_empty() {
            return Err(Fault::InvalidState.into());
        }
        if let Some(heap) = stores.heap.as_mut() {
            heap.enter_realm(RealmId::PRIMARY)?;
        }
        let value = match result {
            Ok(value) => value,
            Err(reason) => {
                let owner = stores.epochs.current().ok_or(Fault::Overflow)?;
                return Err(ExecutionError::Exception(jillclimb_host_value::issue(
                    owner, reason,
                )));
            }
        };
        if let Entry::Module(module) = self {
            if !module.has_tla() {
                return Ok(Value::Undefined);
            }
            let Value::Object(promise) = value else {
                return Err(Fault::InvalidState.into());
            };
            let result =
                stores
                    .environments
                    .evaluation_target(budget, module.scope(), module.code())?;
            if let Some(existing) = result.into_promise(
                budget,
                stores
                    .heap
                    .as_deref_mut()
                    .ok_or(Fault::InvalidState)?
                    .current_results(budget)?,
            )? {
                return if existing == promise {
                    Ok(value)
                } else {
                    Err(Fault::InvalidState.into())
                };
            }
            stores.environments.start_module(
                host,
                budget,
                module.scope(),
                module.code().0,
                promise,
            )?;
        }
        Ok(value)
    }
}

impl<H: Runtime> Owner<State<H>> for Realm<'_, H> {
    type Lock = H::Lock<Slot<State<H>>>;

    fn slot(&self) -> &Self::Lock {
        &self.state
    }

    fn poll(&self, state: &mut State<H>) -> Result<(), Stop> {
        state.execution.budget.poll(self.host)
    }

    fn stopped(&self, state: &State<H>) -> bool {
        self.agent.is_some() && state.execution.budget.status::<Infallible>().is_err()
    }

    fn retire(&self) {
        if let Some(agent) = &self.agent {
            agent.retire();
        }
    }
}

/// Keep the linked namespace and its program together through evaluation.
/// Validation and memoization run outside the native guest poll frame.
struct ImportedModule {
    namespace: ObjectId,
    program: CodeId,
}

impl ImportedModule {
    fn new<H>(state: &Execution<H>, modules: &Evaluation<'_>) -> Result<Self, Fault<H::Error>>
    where
        H: Runtime,
    {
        let namespace = modules.namespace().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        let ObjectKind::ModuleNamespace { program, .. } = heap.kind(namespace)? else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            namespace,
            program: CodeId(program),
        })
    }

    fn finish<H>(
        self,
        host: &H,
        state: &mut Execution<H>,
        import: jillclimb_jobs::Import,
        completion: Result<Value, ExecutionError<H::Error>>,
    ) -> Result<Result<ModuleResult, Value>, ExecutionError<H::Error>>
    where
        H: Runtime,
    {
        let Self { namespace, program } = self;
        let result = match completion {
            Ok(Value::Undefined) => Ok(ModuleResult {
                namespace,
                evaluation: None,
            }),
            Ok(Value::Object(id)) => Ok(ModuleResult {
                namespace,
                evaluation: Some(id),
            }),
            Ok(_) => return Err(Fault::Unsupported.into()),
            Err(ExecutionError::Exception(value)) => Err(value.raw()),
            Err(error) => return Err(error),
        };
        if state.programs.shared(program)?.is_none() {
            state.programs.record_load(
                host,
                &mut state.budget,
                program,
                CodeId(import.referrer),
                import.name,
                result.map(|module| module.namespace),
            )?;
        }
        Ok(result)
    }
}

/// Keep the host, staged state and trusted restore extent together at publication.
struct Initial<'h, H: Runtime> {
    host: &'h H,
    state: State<H>,
    roots: Roots<'h, H>,
    imports: Option<ImportGrant>,
    restored: Option<RestoredObjects>,
}

impl<'h, H: Runtime + ImportHost> Initial<'h, H> {
    fn new(host: &'h H, policy: &Policy) -> Self {
        let mut state = State::new(policy);
        let roots = Roots::new(host, &mut state.execution.budget);
        Self {
            host,
            state,
            roots,
            imports: ImportGrant::sample(host),
            restored: None,
        }
    }
}

/// Stores needed to execute a guest body while the scheduler owns its graph.
struct Execution<H: Runtime> {
    gc_threshold: usize,
    budget: OwnedBudget,
    heap: Option<OwnedHeap<H>>,
    environments: Environments<H>,
    programs: Programs<H>,
    jobs: OwnedJobs<H>,
    suspensions: Suspensions<H, Activation>,
    integers: BigInts<H>,
    buffers: Buffers<H>,
    collections: Collections<H>,
}

struct State<H: Runtime> {
    modules: Modules<H>,
    execution: Execution<H>,
}

impl<H: Runtime> State<H> {
    fn new(policy: &Policy) -> Self {
        Self {
            modules: Modules::new(),
            execution: Execution {
                gc_threshold: MIN_GC_PRESSURE,
                budget: Budget::new(policy),
                heap: None,
                environments: Environments::<H>::new(),
                programs: Programs::new(),
                jobs: OwnedJobs::new(),
                suspensions: Suspensions::<H, Activation>::tracking(Activation::disposing),
                integers: BigInts::new(),
                buffers: Buffers::new(),
                collections: Collections::<H>::new(),
            },
        }
    }

    // The copied queue entry must leave the native stack before polling the
    // guest. Dispatch still rejoins the live head after a fuel suspension.
    fn local_job(&self) -> Result<bool, Fault<H::Error>> {
        if self.execution.jobs.ready() == 0 {
            return Ok(false);
        }
        if let Some(Job::Import(_)) = self.execution.jobs.peek()? {
            return Err(Fault::MissingCapability(Capability::ModuleLoader));
        }
        Ok(true)
    }

    fn visit_rejections(
        &mut self,
        host: &H,
        mut visit: impl FnMut(ObjectId) -> ControlFlow<()>,
    ) -> Result<(), Fault<Infallible>> {
        self.execution
            .budget
            .poll(host)
            .map_err(jillclimb_policy::Stop::fault)?;
        let Some(heap) = &self.execution.heap else {
            return Ok(());
        };
        for index in 0..heap.slot_count_compact()? {
            self.execution
                .budget
                .poll(host)
                .map_err(jillclimb_policy::Stop::fault)?;
            if let Some(ObjectKind::Promise(promise)) = heap.object_at_compact(index)?
                && !promise.handled()
                && matches!(promise.result(), Some(Settlement::Rejected(_)))
                && visit(ObjectId::new(index)).is_break()
            {
                break;
            }
        }
        self.execution
            .budget
            .poll(host)
            .map_err(jillclimb_policy::Stop::fault)
    }

    async fn restore_sections<'s, R>(
        &mut self,
        host: &'s H,
        policy: &Policy,
        checkpoint: &'s Checkpoint,
        reader: &'s mut R,
    ) -> Result<Decoder<'s, H, R>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (mut input, budget) = Decoder::realm(host, reader, checkpoint, policy)?;
        self.execution.budget = budget;
        let secondary = input.named_flag("secondary_realms")?;
        if secondary {
            jillclimb_realm_permission::authorize(host, &mut self.execution.budget)
                .map_err(Fault::widen)?;
        }
        pin!(self.restore_heap(host, &mut input)).await?;
        if secondary
            != self
                .execution
                .heap
                .as_deref()
                .is_some_and(Heap::has_secondary)
        {
            return Err(SnapshotRecordError::RealmFlag.into());
        }
        pin!(self.restore_links(host, &mut input)).await?;
        Ok(input)
    }

    /// Separate the polling frames so temporary results with large host
    /// or codec errors do not accumulate across both phases.
    async fn restore_heap<R>(
        &mut self,
        host: &H,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        self.execution.programs = pin!(Programs::read_snapshot(
            host,
            &mut self.execution.budget,
            input
        ))
        .await?;
        let programs = &self.execution.programs;
        self.execution.integers = pin!(BigInts::read_snapshot(
            host,
            &mut self.execution.budget,
            input
        ))
        .await?;
        self.execution.buffers = pin!(Buffers::read_snapshot(
            host,
            &mut self.execution.budget,
            input
        ))
        .await?;
        let valid_bigint = |id| self.execution.integers.contains(id);
        if input.heap_present()? {
            let collections = pin!(Collections::<H>::read_snapshot(
                host,
                &mut self.execution.budget,
                input
            ))
            .await?;
            let mut heap = pin!(Heap::stage_snapshot(
                host,
                &mut self.execution.budget,
                input,
                |kind| {
                    if jillclimb_buffer_snapshot::external(kind) {
                        return Ok(true);
                    }
                    if let ObjectKind::Function {
                        program, function, ..
                    } = kind
                    {
                        programs.function(CodeId(program), FunctionId(function))?;
                        Ok(true)
                    } else if let ObjectKind::ModuleNamespace { program, .. } = kind {
                        Ok(programs.borrowed(CodeId(program))?.options().goal == Goal::Module)
                    } else if let ObjectKind::BigInt(id) = kind {
                        Ok(valid_bigint(id))
                    } else {
                        Ok(matches!(
                            kind,
                            // Collection links require fallible reads in the
                            // metered heap scan before publication.
                            ObjectKind::Collection(_)
                                | ObjectKind::CollectionIterator(_)
                                | ObjectKind::Proxy { .. }
                                | ObjectKind::Generator(_)
                                | ObjectKind::AsyncGenerator(_)
                                | ObjectKind::Await { .. }
                                | ObjectKind::Promise(_)
                                | ObjectKind::PromiseFunction(_)
                                | ObjectKind::RegExp { .. }
                        ))
                    }
                }
            ))
            .await?;
            heap.check_realm(input)?;
            // Restored jobs may already need a constructor's retained code.
            self.execution
                .programs
                .link_meta(&self.execution.budget, input, Some(&mut heap))?;
            let timers = heap.link_restored_buffers(input, &mut self.execution.buffers)?;
            self.execution.jobs = pin!(jillclimb_job_snapshot::read_snapshot(
                host,
                &mut self.execution.budget,
                input,
                &mut heap,
                timers,
                jillclimb_job_snapshot::Links {
                    valid_bigint,
                    resolve: |id| self.execution.programs.script_or_module(id)
                },
                |input, heap, id| jillclimb_constructors::is_constructor_with(
                    heap,
                    &self.execution.programs,
                    heap.constructor_target(id)?,
                    || { input.check() }
                ),
            ))
            .await?;
            self.execution.collections = heap.link_restored_collections(
                &self.execution.budget,
                input,
                collections,
                |heap, value| Self::valid_value(Some(heap), &self.execution.integers, value),
            )?;
            self.execution.heap = Some(heap);
        } else {
            if self.execution.buffers.count() != 0 {
                return Err(SnapshotError::Invalid);
            }
            self.execution
                .programs
                .link_meta(&self.execution.budget, input, None)?;
        }
        Ok(())
    }

    /// Restore scopes and check the tables that depend on them before
    /// polling the heap scan or decoding any parked frame.
    async fn restore_scopes<R>(
        &mut self,
        host: &H,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let programs = &self.execution.programs;
        let heap = self.execution.heap.as_deref();
        let valid_value = |value| Self::valid_value(heap, &self.execution.integers, value);
        jillclimb_modules::check_loads(input, programs, heap, valid_value)?;
        let mut remaining_modules = input.expected(Resource::Modules);
        self.execution.environments = pin!(Environments::<H>::read_linked_snapshot(
            host,
            &mut self.execution.budget,
            input,
            valid_value,
            |input, id| {
                let heap = heap.ok_or(SnapshotError::Invalid)?;
                jillclimb_constructors::is_constructor_with(
                    heap,
                    programs,
                    heap.constructor_target(id)?,
                    || input.check(),
                )
            },
            |link| match link {
                SnapshotLink::Global { realm, scope } => {
                    let heap = heap.ok_or(Fault::InvalidState)?;
                    Ok(heap.global_scope(realm)? == scope.get())
                }
                SnapshotLink::Parameter { id, .. } => {
                    heap.ok_or(Fault::InvalidState)?.parameter(id)?;
                    Ok(true)
                }
                SnapshotLink::Module(module) => {
                    if programs.borrowed(CodeId(module.program()))?.options().goal != Goal::Module {
                        return Ok(false);
                    }
                    remaining_modules = remaining_modules
                        .checked_sub(1)
                        .ok_or(Fault::InvalidState)?;
                    if let Some(id) = module.evaluation() {
                        return Self::valid_module_result(heap, id);
                    }
                    Ok(true)
                }
                SnapshotLink::PrivateName(id) => {
                    let text = heap.ok_or(Fault::InvalidState)?.string(id)?;
                    Ok(text.len() > 1 && text.first() == Some(&u16::from(b'#')))
                }
                SnapshotLink::Export { owner, id } => {
                    let heap = heap.ok_or(Fault::InvalidState)?;
                    Ok(heap.export_owner(id)? == owner.index())
                }
            },
            |parent, id, binding| {
                let ObjectKind::Function {
                    program,
                    function,
                    environment,
                    ..
                } = heap.ok_or(Fault::InvalidState)?.kind(id)?
                else {
                    return Ok(false);
                };
                let meta = programs.function(CodeId(program), FunctionId(function))?;
                if environment != parent.index() || meta.kind.is_arrow() {
                    return Ok(false);
                }
                let Some(receiver) = binding.receiver() else {
                    return Ok(
                        meta.kind == FunctionKind::DerivedClass && binding.new_target.is_some()
                    );
                };
                let object = matches!(receiver, Value::Object(_));
                if binding.new_target.is_some() {
                    Ok(meta.kind.is_constructor() && object)
                } else {
                    // OrdinaryCallBindThis always binds an object in sloppy code.
                    Ok(!meta.kind.is_class() && (meta.strict || object))
                }
            },
        ))
        .await?;
        if remaining_modules != 0 {
            return Err(SnapshotError::Invalid);
        }
        if input.expected(Resource::Modules) != 0 {
            let heap = self
                .execution
                .heap
                .as_deref_mut()
                .ok_or(SnapshotError::Invalid)?;
            self.modules = pin!(Modules::read_snapshot(
                host,
                &mut self.execution.budget,
                input,
                programs,
                heap,
                &mut self.execution.environments,
                |heap, value| Self::valid_value(Some(heap), &self.execution.integers, value),
            ))
            .await?;
        }
        let heap = self.execution.heap.as_deref();
        self.execution
            .environments
            .check_realm_scopes(input, |input, binding| {
                let code = CodeId(binding.program());
                if self.modules.contains(code, || input.check())? {
                    return Ok(());
                }
                if programs.shared(code)?.is_some() {
                    return Err(SnapshotError::Invalid);
                }
                jillclimb_modules::check_evaluation(input, programs, binding)
            })?;
        jillclimb_module_jobs::check_links(
            input,
            programs,
            &self.execution.environments,
            &self.modules,
            &self.execution.jobs,
            heap,
        )?;
        // Captures can refer forward to bindings decoded after the heap.
        // Check scope IDs only after both tables exist, before publication.
        if let Some(heap) = heap {
            jillclimb_template::check_snapshot(input, heap, programs)?;
        }
        if let Some(heap) = &mut self.execution.heap {
            jillclimb_arguments::check_snapshot(
                input,
                heap,
                &self.execution.environments,
                programs,
            )?;
        }
        Ok(())
    }

    fn valid_value(
        heap: Option<&Heap<H>>,
        integers: &BigInts<H>,
        value: Value,
    ) -> Result<bool, Fault<H::Error>> {
        match value {
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => Ok(true),
            Value::Object(_) | Value::String(_) | Value::Symbol(_) => {
                heap.ok_or(Fault::InvalidState)?.check_value(value)?;
                Ok(true)
            }
            Value::BigInt(id) => Ok(integers.contains(id)),
        }
    }

    /// An asynchronous module evaluates in the primary realm. It can
    /// reject with any guest value but must fulfill with undefined.
    fn valid_module_result(heap: Option<&Heap<H>>, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        let heap = heap.ok_or(Fault::InvalidState)?;
        if heap.realm_of(id)? != RealmId::PRIMARY {
            return Ok(false);
        }
        let ObjectKind::Promise(promise) = heap.kind(id)? else {
            return Ok(false);
        };
        if let Some(Settlement::Fulfilled(value)) = promise.result() {
            return Ok(value == Value::Undefined);
        }
        Ok(true)
    }

    /// Resolve forward heap references and recheck each pattern before
    /// reading parked frames. Scope restoration uses a separate poll so
    /// its error and reservation paths do not enlarge this frame.
    async fn restore_links<R>(
        &mut self,
        host: &H,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        pin!(self.restore_scopes(host, input)).await?;
        let frames = input.expected(Resource::Frames);
        let Some(slots) = self
            .execution
            .heap
            .as_deref()
            .map(Heap::slot_count)
            .transpose()?
        else {
            return if frames == 0 {
                Ok(())
            } else {
                Err(SnapshotError::Invalid)
            };
        };
        let programs = &self.execution.programs;
        let mut owners = jillclimb_activation_snapshot::Coverage::new(frames);
        for index in 0..slots {
            let heap = self.execution.heap.as_ref().ok_or(SnapshotError::Invalid)?;
            let Some(kind) = self.check_restored_slot(input, heap, index)? else {
                continue;
            };
            owners = owners.claim(kind).ok_or(SnapshotError::Invalid)?;
            if let ObjectKind::RegExp { source, flags, .. } = kind {
                let heap = self.execution.heap.as_mut().ok_or(SnapshotError::Invalid)?;
                let request = heap.restored_pattern(source, flags)?;
                if let Some(request) = request {
                    pin!(jillclimb_regexp_snapshot::check(
                        request,
                        host,
                        &mut self.execution.budget,
                        input
                    ))
                    .await?;
                }
            } else {
                self.check_restored_object(input, heap, index, kind)?;
            }
        }
        if !owners.complete() {
            return Err(SnapshotError::Invalid);
        }
        let heap = self.execution.heap.as_ref().ok_or(SnapshotError::Invalid)?;
        heap.check_fields(input, |field, ordinal| {
            let code = programs.borrowed(CodeId(field.program))?;
            Ok(jillclimb_vm_function::valid_field(
                &code,
                FunctionId(field.class),
                FunctionId(field.initializer),
                ordinal,
            ))
        })?;
        if frames != 0 {
            let links = jillclimb_activation_snapshot::Links {
                jobs: &self.execution.jobs,
                heap: self
                    .execution
                    .heap
                    .as_deref_mut()
                    .ok_or(SnapshotError::Invalid)?,
                programs,
                environments: &self.execution.environments,
                integers: &self.execution.integers,
            };
            let parked = pin!(links.read(host, &mut self.execution.budget, input)).await?;
            self.execution.suspensions = parked.claim(input)?;
        }
        Ok(())
    }

    /// Charge each slot and check any references to the restored scopes
    /// before using its object kind to account for parked frames.
    fn check_restored_slot<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        index: u32,
    ) -> Result<Option<ObjectKind>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.check()?;
        if heap.has_secondary()
            && let Some((realm, scope)) = heap.global_at(index)?
        {
            let global = self
                .execution
                .environments
                .environment(scope)
                .map_err(SnapshotError::link)?;
            if !self.execution.environments.is_global(global)?
                || self.execution.environments.realm(global)? != realm
            {
                return Err(SnapshotError::Invalid);
            }
        }

        if let Some((owner, id)) = heap.export_at(index)? {
            SnapshotError::require_link(self.execution.environments.owns_export(owner, id))?;
        }
        if let Some(binding) = heap.private_at(index)? {
            jillclimb_vm_private::check_binding(
                binding,
                heap,
                &self.execution.environments,
                &self.execution.programs,
            )
            .map_err(SnapshotError::link)?;
        }
        Ok(heap.object_at(index)?)
    }

    /// Validate callable and collection links without retaining their
    /// temporary results across a suspended `RegExp` check.
    fn check_restored_object<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        index: u32,
        kind: ObjectKind,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let programs = &self.execution.programs;
        if let ObjectKind::Proxy {
            kind,
            slots: Some(slots),
        } = kind
        {
            let target = heap.constructor_target(slots.target)?;
            let constructor =
                jillclimb_constructors::is_constructor_with(heap, programs, target, || {
                    input.check()
                })?;
            if constructor != (kind == ProxyKind::Constructor) {
                return Err(SnapshotError::Invalid);
            }
        }
        // Two heap objects cannot share one collection brand.
        if let ObjectKind::Collection(id) = kind
            && self.execution.collections.snapshot_owner(id)?.index() != index
        {
            return Err(SnapshotError::Invalid);
        }
        // A cursor can only capture an owner already present in
        // the heap, even at both endpoints of its traversal.
        if let ObjectKind::CollectionIterator(cursor) = kind
            && self
                .execution
                .collections
                .snapshot_iterator_owner(cursor)?
                .index()
                >= index
        {
            return Err(SnapshotError::Invalid);
        }
        if let ObjectKind::Function {
            program,
            function,
            environment,
            home,
        } = kind
        {
            let meta = programs
                .function(CodeId(program), FunctionId(function))
                .map_err(SnapshotError::link)?;
            if meta.kind.is_class() {
                if home.is_none_or(|id| id.index() <= index) {
                    return Err(SnapshotError::Invalid);
                }
            } else if let Some(id) = home
                && (id.index() >= index
                    || !(meta.kind.is_method() || meta.kind == FunctionKind::Initializer))
            {
                return Err(SnapshotError::Invalid);
            }
            let scope = self
                .execution
                .environments
                .environment(environment)
                .map_err(SnapshotError::link)?;
            let realm = self.execution.environments.realm(scope)?;
            if realm != heap.realm_of(ObjectId::new(index))?
                || (realm != RealmId::PRIMARY
                    && programs.borrowed(CodeId(program))?.options().goal == Goal::Module)
            {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }
    fn collector(&mut self) -> (Collector<'_, H>, &mut OwnedBudget) {
        (
            Collector {
                heap: &mut self.execution.heap,
                programs: &mut self.execution.programs,
                environments: &mut self.execution.environments,
                jobs: &mut self.execution.jobs,
                integers: &mut self.execution.integers,
                buffers: &mut self.execution.buffers,
                collections: &mut self.execution.collections,
                suspensions: &mut self.execution.suspensions,
                modules: &mut self.modules,
                threshold: &mut self.execution.gc_threshold,
            },
            &mut self.execution.budget,
        )
    }

    /// Snapshot work is bounded by storage and cancellation, without
    /// consuming the guest's fuel or requesting a new host grant.
    fn collect(&mut self, realm: &Realm<'_, H>, changes: &Changes) -> Result<(), Fault<H::Error>> {
        let (mut stores, budget) = self.collector();
        let mut output = Value::Undefined;
        stores.collect(realm, &mut Boundary::Idle(budget, &mut output), changes)?;
        stores.reset_threshold(budget)
    }
}

enum ActiveGraph<'a, H: Runtime> {
    Realm(&'a mut Modules<H>),
    Nested(Option<NestedJobs<'a>>),
}

enum Boundary<'a, 'b, 'c, H: Runtime> {
    Idle(&'a mut Budget, &'a mut Value),
    Running(&'a mut Stack<'b, H, Activation>, &'a mut Entry<'c>),
}

impl<'c, H: Runtime> Boundary<'_, '_, 'c, H> {
    const fn budget(&mut self) -> &mut Budget {
        match self {
            Self::Idle(budget, _) => budget,
            Self::Running(stack, _) => stack.budget(),
        }
    }

    const fn split(&mut self) -> (&mut Budget, ActiveRoots<'_, 'c, H>) {
        match self {
            Self::Idle(budget, value) => (budget, ActiveRoots::Idle(value)),
            Self::Running(stack, entry) => {
                let (budget, frames) = stack.gc_frames();
                (budget, ActiveRoots::Running(frames, entry))
            }
        }
    }
}

enum ActiveRoots<'a, 'c, H: Runtime> {
    Idle(&'a mut Value),
    Running(StackRoots<'a, H, Activation>, &'a mut Entry<'c>),
}

impl<H: Runtime> ActiveRoots<'_, '_, H> {
    fn trace(&mut self, programs: &Programs<H>, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Idle(value) => {
                **value = gc.value(**value)?;
                Ok(())
            }
            Self::Running(stack, entry) => {
                let root = match entry {
                    Entry::Script(program) => Some(*program),
                    Entry::Module(instance) => {
                        instance.gc(gc)?;
                        None
                    }
                    // Setup has transferred these inputs to the stack. Finish
                    // never reads the original call operands or adapter ID.
                    Entry::Call(..) | Entry::Adapter(_) | Entry::Job => None,
                };
                jillclimb_activation_snapshot::gc_stack(stack, programs, root, gc)
            }
        }
    }
}

struct Collector<'a, H: Runtime> {
    heap: &'a mut Option<OwnedHeap<H>>,
    environments: &'a mut Environments<H>,
    programs: &'a mut Programs<H>,
    jobs: &'a mut Jobs<H>,
    integers: &'a mut BigInts<H>,
    buffers: &'a mut Buffers<H>,
    collections: &'a mut Collections<H>,
    suspensions: &'a mut Suspensions<H, Activation>,
    modules: &'a mut Modules<H>,
    threshold: &'a mut usize,
}

impl<H: Runtime> Collector<'_, H> {
    fn size(&self) -> jillclimb_gc::Result<([usize; 8], usize, usize)> {
        let heap = self
            .heap
            .as_deref()
            .map(Heap::slot_count_compact)
            .transpose()?
            .unwrap_or(0);
        let lengths = [
            usize::try_from(heap).map_err(|_| Fault::Overflow)?,
            self.environments.gc_len()?,
            self.programs.gc_len()?,
            self.buffers.gc_len()?,
            self.collections.gc_len()?,
            self.integers.gc_len()?,
            self.jobs.gc_len()?,
            self.suspensions.len(),
        ];
        let count = lengths
            .into_iter()
            .try_fold(0usize, usize::checked_add)
            .ok_or(Fault::Overflow)?;
        let bytes = count
            .checked_mul(size_of::<jillclimb_gc::GcSlot>())
            .ok_or(Fault::Overflow)?;
        Ok((lengths, count, bytes))
    }

    // The empty global environment and integer zero need no scratch.
    fn empty(&self, realm: &Realm<'_, H>, count: usize) -> bool {
        count == 2 && self.heap.is_none() && realm.roots.is_empty()
    }

    async fn automatic(
        &mut self,
        realm: &Realm<'_, H>,
        mut boundary: Boundary<'_, '_, '_, H>,
        changes: &Changes,
    ) -> Result<(), Fault<H::Error>> {
        let (_, count, bytes) = self.size().map_err(Fault::widen)?;
        // Scratch initialization and dense numbering each visit every
        // slot. Obtain credit for both scans before starting a trace.
        // Actual edge visits are known only after the synchronous rewrite.
        let scans = count.checked_mul(2).ok_or(Fault::Overflow)?;
        pin!(boundary.budget().admit_fuel(realm.host, scans))
            .await
            .map_err(jillclimb_policy::Stop::fault)?;
        pin!(boundary.budget().memory(realm.host, bytes))
            .await
            .map_err(jillclimb_policy::Stop::fault)?;
        let work = match self.collect(realm, &mut boundary, changes) {
            // Tracing samples cancellation while scratch borrows the budget.
            // Preserve that observation before releasing the execution lease.
            Err(Fault::Cancelled) => return Err(boundary.budget().cancel().fault()),
            result => result?,
        };
        pin!(boundary.budget().charge_fuel(realm.host, work)).await?;
        // Keep spare capacity during a running turn. At idle, release
        // scratch before admitting replacements and recomputing pressure.
        if matches!(boundary, Boundary::Idle(..))
            && let Some(heap) = self.heap.as_deref_mut()
            && heap.large_arena()
        {
            pin!(heap.trim(realm.host, boundary.budget())).await?;
        }
        self.reset_threshold(boundary.budget())
    }

    fn collect(
        &mut self,
        realm: &Realm<'_, H>,
        boundary: &mut Boundary<'_, '_, '_, H>,
        changes: &Changes,
    ) -> Result<usize, Fault<H::Error>> {
        let (lengths, count, bytes) = self.size().map_err(Fault::widen)?;
        if self.empty(realm, count) {
            return Ok(0);
        }
        let (budget, mut active) = boundary.split();
        let peak = budget
            .used(Resource::MemoryBytes)
            .checked_add(bytes)
            .ok_or(Fault::Overflow)?;
        if let jillclimb_policy::Limit::Finite(limit) = budget.policy().limit(Resource::MemoryBytes)
            && peak > limit
        {
            return Err(Fault::Exhausted(Resource::MemoryBytes));
        }
        // Marking can unwind on a host loan before changes retire the realm.
        // Keep scratch protected through relocation and host buffer destruction.
        let mut guard = budget.reserve(realm.host, live::MemoryBytes, bytes)?;
        let mut slots = realm.host.gc_slots(count)?;
        let cancelled = || realm.host.cancelled();
        let mut gc = Gc::new(slots.as_mut(), lengths, &cancelled).map_err(Fault::widen)?;
        let result = self.trace(realm, &mut guard, &mut active, &mut gc, changes);
        let work = gc.work();
        drop(slots);
        guard.shrink(bytes)?;
        drop(guard);
        result.map_err(Fault::widen)?;
        Ok(work)
    }

    fn reset_threshold(&mut self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        *self.threshold = gc_limit(
            self.heap.as_deref(),
            self.integers,
            self.environments,
            self.collections,
            budget,
        )
        .map_err(Fault::widen)?;
        Ok(())
    }

    fn trace(
        &mut self,
        realm: &Realm<'_, H>,
        budget: &mut Budget,
        active: &mut ActiveRoots<'_, '_, H>,
        gc: &mut Gc<'_, [(); 0]>,
        changes: &Changes,
    ) -> jillclimb_gc::Result {
        let mut roots = realm.roots.gc_roots(gc)?;
        let gc = roots.collector();
        active.trace(self.programs, gc)?;
        let heap = match self.heap.as_mut() {
            Some(heap) => Some(heap.gc_roots(gc)?),
            None => None,
        };
        let environments = self.environments.gc_roots(gc)?;
        let modules = self.modules.gc_roots(self.programs, gc, budget)?;
        let sources = modules.sources();
        let integers = self.integers.gc_roots(gc)?;
        let jobs = self.jobs.gc_roots(gc)?;
        let buffers = self.buffers.gc_trace(gc)?;
        let collections = self.collections.gc_roots(gc)?;
        let frames = jillclimb_activation_snapshot::gc_roots(self.suspensions, gc)?;
        while let Some((space, id)) = gc.pop()? {
            match space {
                Space::Heap => heap.as_ref().ok_or(Fault::InvalidState)?.visit(id, gc)?,
                Space::Environment => environments.visit(id, gc)?,
                Space::Program => sources.visit(id, gc)?,
                Space::Buffer => buffers.visit(id, gc)?,
                Space::Collection => collections.visit(id, gc)?,
                Space::BigInt => {}
                Space::Job => jobs.visit(id, gc)?,
                Space::Suspension => {
                    jillclimb_activation_snapshot::gc_trace(&frames, id, sources.programs(), gc)?
                }
            }
        }
        gc.plan()?;
        let staged = roots.stage()?;
        // From here a failed rewrite retires the realm under the write lease.
        // Decode private frame slots against the original program indices.
        realm.epochs.renew().ok_or(Fault::Overflow)?;
        changes.mark();
        let gc = staged.commit()?;
        active.trace(sources.programs(), gc)?;
        jillclimb_activation_snapshot::gc_compact(frames, sources.programs(), gc, budget)?;
        jobs.compact(gc, budget)?;
        environments.compact(gc, budget)?;
        modules.compact(gc, budget)?;
        buffers.compact(gc, budget)?;
        collections.compact(gc, budget)?;
        integers.compact(gc, budget)?;
        if let Some(heap) = heap {
            heap.compact(gc, budget)?;
        }
        Ok(())
    }
}

/// The frame stack owns the budget during execution. All entries and
/// callbacks share these same stores, with lazy heap initialization.
struct Stores<'a, H: Runtime> {
    setup: SetupAuthority<'a>,
    roots: &'a dyn Retain<H::Error>,
    epochs: &'a Epochs,
    gc_threshold: &'a mut usize,
    suspensions: &'a mut Suspensions<H, Activation>,
    heap: &'a mut Option<OwnedHeap<H>>,
    environments: &'a mut Environments<H>,
    programs: &'a mut Programs<H>,
    jobs: &'a mut Jobs<H>,
    integers: &'a mut BigInts<H>,
    buffers: &'a mut Buffers<H>,
    agent: Option<&'a Agent<'a>>,
    collections: &'a mut Collections<H>,
    json: &'a mut jillclimb_json_builtin::Work<H>,
}

impl<H: Runtime> Stores<'_, H> {
    /// Keep return and unwinding temporaries off the dispatch frame while
    /// the interpreter is polling a guest instruction.
    async fn resume(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        root: Option<&Program<&[u8]>>,
        dst: Option<Register>,
        result: Result<Value, Value>,
        trace: Option<&mut ExceptionTrace<'_>>,
    ) -> Result<Flow, Fault<H::Error>> {
        let mut view = stack.top()?;
        if let Some(heap) = self.heap.as_mut() {
            view.context.activate(heap, self.environments)?;
        }
        if let Activation::Native(native) = view.context {
            // An intrinsic error can initiate cleanup without a guest
            // unwind. Its suppressed callback must not supply frames.
            let suppress = trace.is_some()
                && native.preserves_throw(self.heap.as_ref().ok_or(Fault::InvalidState)?);
            let reply = native.reply(result);
            let mut calls = self.calls(host).ok_or(Fault::InvalidState)?;
            let next = match reply {
                jillclimb_vm_call::NativeReply::Json(reply) => {
                    pin!(calls.resume_json(stack, reply)).await
                }
                jillclimb_vm_call::NativeReply::Method(reply) => {
                    pin!(calls.resume_method(stack, reply)).await
                }
                jillclimb_vm_call::NativeReply::Work(reply) => {
                    pin!(calls.resume_work(stack, reply)).await
                }
                jillclimb_vm_call::NativeReply::Builtin(reply) => {
                    pin!(calls.resume_builtin(stack, reply)).await
                }
            }?;
            if let Some(trace) = trace {
                let saved = trace.cleanup.take().is_some();
                if suppress && !saved {
                    trace.clear();
                }
                if matches!(&next, Flow::Call(CallAction::Invoke(..)))
                    && let Activation::Native(owner) = stack.top()?.context
                    && owner.preserves_throw(self.heap.as_ref().ok_or(Fault::InvalidState)?)
                {
                    trace.cleanup = Some(stack.depth());
                } else if !next.propagates_throw(result, saved) {
                    trace.clear();
                }
            }
            Ok(next)
        } else if let Some(reason) = self.complete_guest(host, root, &mut view, dst, result)? {
            if let Some(trace) = trace
                && let Activation::Guest(cursor) = view.context
                && !matches!(
                    cursor.returns,
                    FrameReturn::Async(_) | FrameReturn::AsyncGenerator(_)
                )
            {
                pin!(trace.record(host, view.budget, root, self.programs, cursor)).await?;
            }
            finish_guest(host, stack, self, Err(reason))
        } else {
            if let Some(trace) = trace {
                trace.clear();
            }
            Ok(Flow::Run)
        }
    }

    fn collection_due(&self, budget: &Budget) -> Result<bool, Fault<H::Error>> {
        Ok(gc_pressure(
            self.heap.as_deref(),
            self.integers,
            self.environments,
            self.collections,
            budget,
        )
        .map_err(Fault::widen)?
            >= *self.gc_threshold)
    }

    async fn collect_guest(
        &mut self,
        realm: &Realm<'_, H>,
        stack: &mut Stack<'_, H, Activation>,
        entry: &mut Entry<'_>,
        modules: &mut Modules<H>,
        changes: &Changes,
    ) -> Result<bool, Fault<H::Error>> {
        // A native caller or pending operation may retain indices outside
        // the guest stack. Retry after the next dispatch in that case.
        if self.json.end() != 0
            || self.heap.as_deref().is_some_and(Heap::has_work)
            || !realm.can_collect(self.suspensions, stack.budget())?
            || stack
                .nearest(
                    realm.host,
                    |c| matches!(c, Activation::Native(native) if !native.is_reaction()),
                )?
                .is_some()
        {
            return Ok(false);
        }
        let mut collector = Collector {
            heap: self.heap,
            programs: self.programs,
            environments: self.environments,
            jobs: self.jobs,
            integers: self.integers,
            buffers: self.buffers,
            collections: self.collections,
            suspensions: self.suspensions,
            modules,
            threshold: self.gc_threshold,
        };
        pin!(collector.automatic(realm, Boundary::Running(stack, entry), changes)).await?;
        Ok(true)
    }

    /// Advance a suspended instruction or transfer to its handler. An
    /// uncaught exception must unwind this guest frame in the dispatch loop.
    fn complete_guest(
        &self,
        host: &H,
        root: Option<&Program<&[u8]>>,
        view: &mut View<'_, Activation>,
        dst: Option<Register>,
        result: Result<Value, Value>,
    ) -> Result<Option<Value>, Fault<H::Error>> {
        let Activation::Guest(context) = view.context else {
            return Err(Fault::InvalidState);
        };
        match result {
            Ok(value) => {
                if let Some(dst) = dst {
                    write(view.registers, dst, value)?;
                }
                context.advance()?;
            }
            Err(value) => {
                let program = current(root, self.programs, context)?;
                let site = FrameSite::new(&program, context.function, context.pc)
                    .map_err(jillclimb_policy::Stop::fault)?;
                let Some(handler) = site
                    .handler(host, view.budget)
                    .map_err(jillclimb_policy::Stop::fault)?
                else {
                    return Ok(Some(value));
                };
                context.unwind(host, view.budget, self.environments, handler.scopes)?;
                write(view.registers, handler.dst, value)?;
                context.pc = handler.target;
            }
        }
        Ok(None)
    }

    /// Keep call dispatch off the native stack while polling guest instructions.
    async fn call(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        nested_jobs: Option<NestedJobs<'_>>,
        changes: &Changes,
        action: CallAction,
    ) -> Result<Flow, Fault<H::Error>> {
        let mut calls = self.calls(host).ok_or(Fault::InvalidState)?;
        match action {
            CallAction::Checkpoint => pin!(calls.checkpoint(stack, nested_jobs)).await,
            CallAction::Invoke(target, input) => {
                changes.mark();
                pin!(calls.start(stack, target, CallArgs::from(&input))).await
            }
            CallAction::InvokeBuiltin(call) => {
                changes.mark();
                pin!(calls.start_builtin(stack, call)).await
            }
            CallAction::Dispatch(dispatch) => pin!(calls.dispatch(stack, dispatch)).await,
            CallAction::Super(op) => {
                changes.mark();
                pin!(calls.derived(stack, op)).await
            }
        }
    }

    fn calls<'a>(&'a mut self, host: &'a H) -> Option<Calls<'a, H>> {
        Some(Calls {
            host,
            roots: self.roots,
            epochs: self.epochs,
            heap: self.heap.as_mut()?,
            environments: self.environments,
            programs: self.programs,
            jobs: self.jobs,
            integers: self.integers,
            buffers: self.buffers,
            agent: self.agent,
            collections: self.collections,
            json: self.json,
        })
    }
}

/// Result of one embedder-scheduled atomic timeout poll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timeout {
    /// No timeout job exists. No clock service was requested.
    Idle,
    /// Earliest deadline in UTC milliseconds since the Unix epoch.
    /// `i64::MAX` denotes a deadline beyond every supported clock value.
    PendingAt(i64),
    /// One wait expired. Run its reactions with `Realm::run_next_job`.
    Fired,
}

/// Host-owned scratch space for [`Realm::execute_with_trace`]. Both limits are
/// chosen by the caller. Names share a pool of UTF-16 code units, filled
/// innermost first. No realm handles or references to guest storage survive.
pub struct ExceptionTrace<'a> {
    frames: &'a mut [GuestFrame],
    names: &'a mut [u16],
    count: usize,
    used: usize,
    omitted: bool,
    cleanup: Option<usize>,
    visible: bool,
}

impl<'a> ExceptionTrace<'a> {
    pub const fn new(frames: &'a mut [GuestFrame], names: &'a mut [u16]) -> Self {
        Self {
            frames,
            names,
            count: 0,
            used: 0,
            omitted: false,
            cleanup: None,
            visible: false,
        }
    }

    /// Frames and their static names, innermost first. Empty unless the
    /// evaluation returned [`ExecutionError::Exception`].
    pub fn frames(&self) -> impl ExactSizeIterator<Item = (&GuestFrame, Option<&[u16]>)> {
        self.frames
            .iter()
            .take(if self.visible { self.count } else { 0 })
            .map(|frame| {
                let name = frame.name.clone().and_then(|range| self.names.get(range));
                (frame, name)
            })
    }

    /// Whether the frame buffer omitted outer guest frames.
    pub const fn truncated(&self) -> bool {
        self.visible && self.omitted
    }

    const fn clear(&mut self) {
        self.count = 0;
        self.used = 0;
        self.omitted = false;
        self.cleanup = None;
        self.visible = false;
    }

    async fn record<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        root: Option<&Program<&[u8]>>,
        programs: &Programs<H>,
        cursor: &Cursor,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Runtime,
    {
        if self.omitted {
            return Ok(());
        }
        pin!(budget.charge_fuel(host, 1)).await?;
        let program = if let Some(code) = cursor.code {
            let Some(serial) = programs.guest_serial(code)? else {
                return Ok(());
            };
            Some(serial)
        } else {
            None
        };
        let Some(frame) = self.frames.get_mut(self.count) else {
            self.omitted = true;
            return Ok(());
        };
        *frame = GuestFrame {
            instruction: cursor.pc.0,
            program,
            function: cursor.function.map(|id| id.0),
            ..GuestFrame::default()
        };
        if let Some(id) = cursor.function {
            let program = current(root, programs, cursor)?;
            let function = program.function(id).ok_or(Fault::InvalidState)?;
            if function.source_start < function.source_end {
                frame.source = Some(function.source_start..function.source_end);
            }
            if let Some(id) = function.name {
                let Some(jillclimb_bytecode::Constant::String(text)) = program.constant(id) else {
                    return Err(Fault::InvalidState);
                };
                let units = program.text(text).ok_or(Fault::InvalidState)?;
                let dest = self.names.get_mut(self.used..).ok_or(Fault::InvalidState)?;
                let len = dest.len().min(units.len());
                frame.name_truncated = len < units.len();
                pin!(budget.charge_fuel(host, len)).await?;
                for (slot, unit) in dest.iter_mut().zip(units) {
                    *slot = unit;
                }
                let end = self.used.checked_add(len).ok_or(Fault::Overflow)?;
                frame.name = Some(self.used..end);
                self.used = end;
            }
        }
        self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }
}

/// Positions are local to the frame's defining program. Bytecode has no
/// per-instruction source map. The optional half-open span covers the whole
/// function in [`Program::encoded_source_bytes`].
#[derive(Clone, Debug, Default)]
pub struct GuestFrame {
    pub instruction: u32,
    /// Defining program within this unwind, absent for an unretained script.
    /// A restore may reuse a serial, so compare only within one trace.
    pub program: Option<u64>,
    /// Function table index, absent at top level.
    pub function: Option<u32>,
    pub source: Option<core::ops::Range<u32>>,
    /// The returned name is a prefix and may end in an unpaired surrogate.
    pub name_truncated: bool,
    name: Option<core::ops::Range<usize>>,
}

/// A diagnostic label can also describe errors outside the VM's `ErrorKind` set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorLabel {
    Intrinsic(ErrorKind),
    Aggregate,
    Suppressed,
    Other,
}

impl fmt::Display for ErrorLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Intrinsic(kind) => fmt::Display::fmt(kind, f),
            Self::Aggregate => f.write_str("AggregateError"),
            Self::Suppressed => f.write_str("SuppressedError"),
            Self::Other => f.write_str("Error"),
        }
    }
}

/// Linking failures are separate from exceptions thrown during evaluation.
#[derive(Debug)]
pub enum ModuleError<E> {
    Link(LinkFailure),
    Execution(ExecutionError<E>),
}

impl<E> From<ExecutionError<E>> for ModuleError<E> {
    fn from(value: ExecutionError<E>) -> Self {
        Self::Execution(value)
    }
}

impl<E> From<Fault<E>> for ModuleError<E> {
    fn from(value: Fault<E>) -> Self {
        Self::Execution(ExecutionError::Fault(value))
    }
}

impl<E: fmt::Display> fmt::Display for ModuleError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link(failure) => failure.fmt(f),
            Self::Execution(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for ModuleError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Link(failure) => Some(failure),
            Self::Execution(error) => Some(error),
        }
    }
}

/// Debugger-facing object categories. Use `Realm::promise_result` to inspect
/// the settlement of a promise. Proxies are opaque even when callable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectPreview {
    Ordinary,
    Array(u32),
    Function,
    AsyncFunction,
    Resolve,
    Reject,
    Promise,
    Proxy,
    Opaque,
}

#[derive(Debug)]
pub enum ExecutionError<E, V = ValueHandle> {
    Busy,
    /// The queued job needs a language call slot. It remains at the head for retry.
    JobCallLimit,
    Exception(V),
    Fault(Fault<E>),
}

impl<E, V> From<Fault<E>> for ExecutionError<E, V> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E: fmt::Display, V> fmt::Display for ExecutionError<E, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("realm already in use"),
            Self::JobCallLimit => f.write_str("queued job needs a call slot"),
            Self::Exception(_) => f.write_str("uncaught JavaScript exception"),
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static, V: fmt::Debug> Error for ExecutionError<E, V> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy | Self::JobCallLimit | Self::Exception(_) => None,
        }
    }
}

fn validate_root<H>(
    heap: Option<&Heap<H>>,
    integers: &BigInts<H>,
    value: Value,
) -> Result<(), Fault<H::Error>>
where
    H: Runtime,
{
    match value {
        Value::Undefined | Value::Null | Value::Number(_) | Value::Boolean(_) => Ok(()),
        Value::BigInt(id) => integers.get(id).map(|_| ()),
        Value::Object(_) | Value::String(_) | Value::Symbol(_) => {
            heap.ok_or(Fault::InvalidState)?.check_value(value)
        }
    }
}

fn gc_pressure<H>(
    heap: Option<&Heap<H>>,
    integers: &BigInts<H>,
    environments: &Environments<H>,
    collections: &Collections<H>,
    budget: &Budget,
) -> jillclimb_gc::Result<usize>
where
    H: Runtime,
{
    let slots = heap.map_or(0, Heap::gc_weight);
    let bytes = budget
        .used(Resource::MemoryBytes)
        .checked_shr(12)
        .ok_or(Fault::Overflow)?;
    Ok(slots
        .saturating_add(integers.gc_weight())
        .saturating_add(environments.gc_len()?)
        .saturating_add(collections.gc_len()?)
        .saturating_add(bytes))
}

fn gc_limit<H>(
    heap: Option<&Heap<H>>,
    integers: &BigInts<H>,
    environments: &Environments<H>,
    collections: &Collections<H>,
    budget: &Budget,
) -> jillclimb_gc::Result<usize>
where
    H: Runtime,
{
    Ok(
        gc_pressure(heap, integers, environments, collections, budget)?
            .saturating_mul(2)
            .max(MIN_GC_PRESSURE),
    )
}

fn current<'a, H>(
    root: Option<&'a Program<&[u8]>>,
    programs: &'a Programs<H>,
    context: &Cursor,
) -> Result<Program<&'a [u8]>, Fault<H::Error>>
where
    H: ProgramHost,
{
    if let Some(id) = context.code {
        programs.borrowed(id)
    } else {
        root.and_then(Program::borrowed).ok_or(Fault::InvalidState)
    }
}

/// Only an uncaught throw or a return completes an activation. Errors
/// from [[Construct]] apply after the callee's handlers have left the stack.
fn finish_guest<H>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    stores: &mut Stores<'_, H>,
    result: Result<Value, Value>,
) -> Result<Flow, Fault<H::Error>>
where
    H: Runtime,
{
    let Activation::Guest(cursor) = *stack.top()?.context else {
        return Err(Fault::InvalidState);
    };
    let destination = match cursor.returns {
        FrameReturn::Ordinary(dst) | FrameReturn::Construct(_, dst) => dst,
        FrameReturn::Async(_) => return Ok(Flow::Async(Async::Finish(result))),
        FrameReturn::Generator(_) | FrameReturn::AsyncGenerator(_) => {
            return Ok(Flow::Generator(Generator::Finish(result)));
        }
        FrameReturn::SuspendedGenerator(_) => return Err(Fault::InvalidState),
    };
    stack.pop()?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => return Ok(Flow::Complete(None, Err(reason))),
    };
    match cursor.returned(host, stack.budget(), stores.environments, value)? {
        Ok(value) => {
            if cursor.function.is_some() {
                stores
                    .environments
                    .leave_call(host, stack.budget(), cursor.base)?;
            }
            Ok(Flow::Complete(destination, Ok(value)))
        }
        Err(reason) => {
            // [[Construct]] creates return errors after restoring the
            // caller, which can be a foreign builtin or a super call.
            let heap = stores.heap.as_mut().ok_or(Fault::InvalidState)?;
            let caller = stack.top()?;
            let restored = caller.context.activate(heap, stores.environments)?;
            Ok(restored.construct_error(reason))
        }
    }
}
