//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::future::poll_fn;
use core::ops::ControlFlow;
use core::pin::pin;
use core::task::Poll;

use jillclimb_atomics_wait::NextTimeout;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bootstrap::Pristine;
use jillclimb_buffers::{BindError, BufferHost, Buffers, SharedId};
use jillclimb_builtin::{BuiltinHost, ClockHost, EntropyHost};
use jillclimb_bytecode::{FunctionId, FunctionKind, Goal, Instruction, Program, Register};
use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_cursor::Cursor;
use jillclimb_environment::{BindingKind, EnvironmentAccess, Environments, SnapshotLink};
use jillclimb_extension::{ExtensionHost, ExtensionId, HostBinding, OrdinaryProperty, OwnValue};
use jillclimb_frames::{Arguments, Stack, StackHost, View};
use jillclimb_functions::Invocation;
use jillclimb_handler::Handler;
use jillclimb_heap::{Heap, ObjectKind, ProxyKind};
use jillclimb_import_permission::{ImportHost, ImportPermission};
use jillclimb_intrinsic::{Builtin, Intrinsic, JsonMethod};
use jillclimb_jobs::{Function as PromiseFunction, Job, JobHost, Jobs, Settlement};
use jillclimb_lexical::Bindings;
use jillclimb_module_graph::{
    DynamicRequest, Evaluation, LinkError, ModuleKey, ModuleLoader, Plan, Root,
};
use jillclimb_module_jobs::{Dispatch, ModuleResult};
use jillclimb_module_state::{ModuleStateHost, Modules, Prior, Readiness, Stage};
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Capability, Fault, Host, Policy, Resource};
use jillclimb_programs::{AdapterId, CodeId, Pending, ProgramHost, Programs};
use jillclimb_realm_lease::{Changes, ReadLease, Retirement, Slot, SnapshotWait, WriteLease};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_shared_wait::{Agent, Delivery, Reason, WaitQueue};
use jillclimb_snapshot::{
    Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_value::{BigIntId, ObjectId, RealmId, StringId, Value};
use jillclimb_vm_call::{
    Activation, Async, CallAction, CallArgs, Calls, Flow, Generator, GuestError,
};
use jillclimb_vm_dynamic::DynamicCompiler;
use jillclimb_vm_flow::{Step, write};
use jillclimb_vm_step::Action;

pub use jillclimb_realm_lease::Lock;

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime:
    BuiltinHost
    + ExtensionHost
    + EnvironmentAccess<EnvironmentError = <Self as Host>::Error>
    + ClockHost<<Self as Host>::Error>
    + EntropyHost<<Self as Host>::Error>
    + StackHost<Activation, StackError = <Self as Host>::Error>
    + SuspensionAccess<Activation>
    + ProgramHost
    + ModuleStateHost
    + JobHost
    + BigIntHost
    + BufferHost
    + DynamicCompiler
    + ImportHost
    + SecondaryRealmHost
    + CollectionAccess<CollectionError = <Self as Host>::Error>
{
    type Lock<T: Send>: Lock<T> + Send + Sync;
}

/// One isolated guest instance. Cumulative execution charges survive calls.
/// A suspended execution future retains exclusive access. Cancelling or
/// dropping it can retire the realm and cannot undo completed host effects.
///
/// Host service grants require an `ObjectHandle` from this instance.
/// Guest values, including thrown values and promise results, use numeric
/// slots. Calls and inspection check slot contents but cannot detect equal
/// slots from different instances. Keep these values with their issuer.
pub struct Realm<'h, H: Runtime> {
    host: &'h H,
    imports: bool,
    agent: Option<Agent<'h>>,
    template: Option<&'h Pristine<H>>,
    restored_slots: u32,
    state: H::Lock<Slot<State<H>>>,
}

impl<'h, H: Runtime> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self::with_state(host, State::new(policy))
    }

    fn with_state(host: &'h H, mut state: State<H>) -> Self {
        state.budget.start_execution();
        Self {
            host,
            imports: host.imports().granted(),
            template: None,
            agent: None,
            restored_slots: 0,
            state: H::Lock::occupied(Slot::new(state)),
        }
    }

    /// Copy pristine built-ins on first use. Storage, execution charges and
    /// capabilities belong to this host and realm alone.
    pub fn from_template(host: &'h H, policy: &Policy, template: &'h Pristine<H>) -> Self {
        let mut realm = Self::new(host, policy);
        realm.template = Some(template);
        realm
    }

    /// Export an idle realm. Store the returned checkpoint separately from
    /// untrusted guest data. Discard partial output after any error.
    pub fn snapshot<W>(
        &self,
        writer: &mut W,
    ) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(SnapshotError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        match self.snapshot_blocker(state)? {
            Some(SnapshotBlocker::ExternalWait) => Err(SnapshotError::Busy),
            Some(SnapshotBlocker::Disposal) => Err(Fault::Unsupported.into()),
            None => self.export(state, writer),
        }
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
    ) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer + Send,
    {
        let wait = SnapshotWait::new(&self.state).ok_or(SnapshotError::Busy)?;
        poll_fn(|cx| {
            let lease = wait.acquire(cx.waker());
            if self.host.cancelled() {
                return Poll::Ready(Err(Fault::Cancelled.into()));
            }
            let Some(lease) = lease else {
                return Poll::Pending;
            };
            let state = lease.state().ok_or(Fault::InvalidState)?;
            if self.snapshot_blocker(state)?.is_some() {
                return Poll::Pending;
            }
            Poll::Ready(self.export(state, writer))
        })
        .await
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
        state.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled);
        }
        // The external wait queue must deliver or expire its registration
        // before a restored copy can safely assume responsibility.
        if self.agent.as_ref().is_some_and(Agent::occupied) {
            return Ok(Some(SnapshotBlocker::ExternalWait));
        }
        if state
            .suspensions
            .any_context(self.host, Activation::disposing)?
        {
            return Ok(Some(SnapshotBlocker::Disposal));
        }
        Ok(None)
    }

    fn export<W>(
        &self,
        state: &State<H>,
        writer: &mut W,
    ) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let State {
            budget,
            heap,
            environments,
            programs,
            modules,
            jobs,
            integers,
            buffers,
            suspensions,
            collections,
        } = state;
        let mut out = Encoder::realm(self.host, writer, budget, suspensions.len())?;
        out.named_flag(
            "secondary_realms",
            heap.as_ref().is_some_and(Heap::has_secondary),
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
                heap: heap.as_ref().ok_or(Fault::InvalidState)?,
                programs,
                environments,
                integers,
            }
            .write(&mut out, suspensions)?;
        }
        out.finish()
    }

    /// Validate all sections and EOF in isolation under the tighter of
    /// the saved and current limits. Spent fuel above the new limit stays
    /// recorded and leaves zero credit.
    ///
    /// Duplicate checks temporarily count against the memory limit.
    /// Compact `BigInt` tables with more than 32 entries need four bytes
    /// per entry. Indexed tables reuse their buckets. Heavy collisions
    /// in the string index require 12 bytes per string record plus 12
    /// bytes per UTF-16 unit in the physical span of possible duplicates.
    ///
    /// Recreate realms with missing locale or adapter metadata, or with
    /// bytecode that cannot safely unwind a private class scope. Even a
    /// recent snapshot can contain migrated code. Restore cannot identify
    /// lost grants or undo past effects in an image an older reader already
    /// accepted and saved again. Use only images whose history you trust.
    ///
    /// Host functions start unbound. Recover a trusted handle with
    /// [`Self::trusted_restored_object`] and call [`Self::bind_function`]
    /// only if every alias may use the service.
    pub async fn restore<R>(
        host: &'h H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut state = State::new(policy);
        pin!(state.restore(host, policy, checkpoint, reader)).await?;
        let restored_slots = match &state.heap {
            Some(heap) => heap.slot_count()?,
            None => 0,
        };
        let mut realm = Self::with_state(host, state);
        realm.restored_slots = restored_slots;
        Ok(realm)
    }

    /// Recover an identity saved by the host alongside this exact snapshot.
    /// The caller must authenticate the slot and snapshot together. Never
    /// import a slot selected by guest code or by an untrusted reader.
    pub fn trusted_restored_object(
        &self,
        id: ObjectId,
    ) -> Result<ObjectHandle<'_>, ExecutionError<H::Error>> {
        if id.index() >= self.restored_slots {
            return Err(Fault::InvalidState.into());
        }
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        state.heap.as_ref().ok_or(Fault::InvalidState)?.kind(id)?;
        Ok(self.object_handle(id))
    }

    const fn object_handle(&self, id: ObjectId) -> ObjectHandle<'_> {
        ObjectHandle {
            owner: &self.restored_slots,
            id,
        }
    }

    fn local_object(&self, object: ObjectHandle<'_>) -> Result<ObjectId, Fault<H::Error>> {
        if !core::ptr::eq(object.owner, &raw const self.restored_slots) {
            return Err(Fault::InvalidState);
        }
        Ok(object.id)
    }

    /// Read an idle realm's current charge without spending fuel. Live
    /// resources report current reservations, cumulative resources report
    /// all work charged so far.
    pub fn used(&self, resource: Resource) -> Result<usize, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        Ok(state.budget.used(resource))
    }

    /// Inspect UTF-16 code units, including unpaired surrogates. The handle
    /// must originate in this realm. Execution stays excluded during the read.
    pub fn with_string<T>(
        &self,
        id: StringId,
        read: impl FnOnce(&[u16]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        Ok(read(heap.string(id)?))
    }

    /// Install a new binding on the global object or an ordinary object
    /// from this realm. Existing own properties cannot be replaced.
    pub async fn install(
        &self,
        parent: Option<ObjectHandle<'_>>,
        name: &str,
        binding: HostBinding,
    ) -> Result<ObjectHandle<'_>, ExecutionError<H::Error>> {
        let parent = parent.map(|handle| self.local_object(handle)).transpose()?;
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = pin!(self.heap(&mut state.budget, &mut state.heap)).await?;
        let mut setup = state.budget.host_setup();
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
        changes.publish(self.host, setup.budget())?;
        Ok(self.object_handle(object))
    }

    /// Explicitly bind a host function or revoke all its aliases with
    /// `None`. Use trusted object identities from this realm. Never take
    /// the service or the identity to authorize from an untrusted snapshot.
    pub fn bind_function(
        &self,
        object: ObjectHandle<'_>,
        service: Option<ExtensionId>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let object = self.local_object(object)?;
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
        state.budget.check(self.host)?;
        jillclimb_extension::bind(
            self.host,
            state.budget.host_setup().budget(),
            heap,
            object,
            service,
        )?;
        changes.mark();
        changes.publish(self.host, &mut state.budget)?;
        Ok(())
    }

    /// Authorize an isolated `SharedArrayBuffer` to use an existing
    /// host block. All views observe the replacement. The isolated bytes
    /// are discarded, never copied into another agent's memory. Only grant
    /// known objects from this instance. This is a one-time operation.
    pub async fn bind_shared(
        &self,
        object: ObjectHandle<'_>,
        key: SharedId,
    ) -> Result<(), BindError<H::Error>> {
        let object = self.local_object(object)?;
        self.bind_shared_inner(object, key)
            .await
            .map_err(|e| e.map_fault(Fault::widen))
    }

    async fn bind_shared_inner(
        &self,
        object: ObjectId,
        key: SharedId,
    ) -> Result<(), BindError<Infallible>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(BindError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(BindError::WrongKind)?;
        let mut setup = state.budget.host_setup();
        let id = jillclimb_shared_object::eligible(self.host, setup.budget(), heap, object).await?;
        state
            .buffers
            .bind(self.host, setup.budget(), id, key)
            .await?;
        changes.mark();
        changes
            .publish_compact(self.host, setup.budget())
            .map_err(jillclimb_policy::Stop::fault)?;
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
            let Some(mut lease) = WriteLease::new(&self.state, self) else {
                return Err(BindError::Busy);
            };
            let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
            state
                .budget
                .poll(self.host)
                .map_err(jillclimb_policy::Stop::fault)?;
            if self.agent.is_some() {
                return Err(BindError::AlreadyBound);
            }
            let agent = Agent::join(self.host, state.budget.host_setup().budget(), queue)?;
            state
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
        id: BigIntId,
        read: impl FnOnce(bool, &[u32]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let integer = state.integers.get(id)?;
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
        mut visit: impl FnMut(&[u16], GlobalBinding, Option<Value>) -> ControlFlow<()>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        state.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled.into());
        }
        let Some(heap) = &state.heap else {
            return Ok(());
        };
        let flow = state.environments.visit_global(|name, kind, value| {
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
            Ok(visit(heap.string(name)?, kind, value))
        })?;
        if flow.is_continue() {
            let global = heap.intrinsic_in(RealmId::PRIMARY, Intrinsic::Global)?;
            heap.visit_enumerable(self.host, global, usize::MAX, |name, value| {
                visit(name, GlobalBinding::Property, value)
            })?;
        }
        Ok(())
    }

    /// Check ownership before reading an ordinary object's own property.
    /// Any guest slots in the result belong to this instance.
    pub fn inspect_object(
        &self,
        object: ObjectHandle<'_>,
        key: &[u16],
    ) -> Result<Option<OrdinaryProperty>, ExecutionError<H::Error>> {
        self.inspect_ordinary(self.local_object(object)?, key)
    }

    /// Inspect a realm-local ordinary object, error or guest function under the
    /// host's cancellation checks. Other object kinds return `None`. The
    /// lookup never calls guest code or follows prototypes.
    pub fn inspect_ordinary(
        &self,
        object: ObjectId,
        key: &[u16],
    ) -> Result<Option<OrdinaryProperty>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        state.budget.check(self.host)?;
        let result = jillclimb_extension::inspect_ordinary(
            self.host,
            state.budget.host_setup().budget(),
            heap,
            &state.integers,
            object,
            key,
        );
        state.budget.check(self.host)?;
        Ok(result?)
    }

    /// Inspect the head of the ready job queue without consuming it or
    /// running guest code. An import still needs its loader. This excludes
    /// dormant reactions, remote notifications and timers.
    pub fn has_ready_job(&self) -> Result<bool, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, _)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        if let Err(stop) = state.budget.poll(self.host) {
            return Err(ExecutionError::Fault(stop.fault()));
        }
        let ready = state.jobs.peek()?.is_some();
        if let Err(stop) = state.budget.poll(self.host) {
            return Err(ExecutionError::Fault(stop.fault()));
        }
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
        self.visit_rejections(|id| {
            if result == UnhandledRejections::None {
                result = UnhandledRejections::One(id);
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
        visit: impl FnMut(ObjectId) -> ControlFlow<()>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, _)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        match state.visit_rejections(self.host, visit) {
            Ok(()) => Ok(()),
            Err(error) => Err(ExecutionError::Fault(error.widen())),
        }
    }

    /// Classify an intrinsic error object by its internal slot and direct
    /// prototype. Guest-controlled names and accessors are never read.
    pub fn error_kind(&self, value: Value) -> Result<Option<ErrorKind>, ExecutionError<H::Error>> {
        match self.error_label(value)? {
            Some(ErrorLabel::Intrinsic(kind)) => Ok(Some(kind)),
            _ => Ok(None),
        }
    }

    /// Label a branded error for display without reading guest properties.
    /// A subclass or replaced prototype may hide the original constructor.
    pub fn error_label(
        &self,
        value: Value,
    ) -> Result<Option<ErrorLabel>, ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        let Value::Object(id) = value else {
            return Ok(None);
        };
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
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
        id: ObjectId,
        max_slots: usize,
        mut visit: impl FnMut(&[u16], OwnValue) -> ControlFlow<()>,
    ) -> Result<(ObjectPreview, bool), ExecutionError<H::Error>> {
        let Some(lease) = ReadLease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.state().ok_or(Fault::InvalidState)?;
        state.budget.status()?;
        if self.host.cancelled() {
            return Err(Fault::Cancelled.into());
        }
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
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
                visit(name, value.map_or(OwnValue::Accessor, OwnValue::Data))
            })?
        } else {
            false
        };
        Ok((preview, truncated))
    }

    async fn heap<'a>(
        &self,
        budget: &mut Budget,
        heap: &'a mut Option<Heap<H>>,
    ) -> Result<&'a mut Heap<H>, Fault<H::Error>> {
        if heap.is_none() {
            *heap = Some(if let Some(template) = self.template {
                pin!(template.instantiate(self.host, budget)).await?
            } else {
                let mut setup = budget.host_setup();
                pin!(jillclimb_bootstrap::initialize(self.host, setup.budget())).await?
            });
        }
        heap.as_mut().ok_or(Fault::InvalidState)
    }

    /// Decode UTF-8 JSON data using the original realm intrinsic. Invalid
    /// UTF-8 and invalid JSON both produce guest syntax errors. The input is
    /// data, never JavaScript source or a call to an overridable property.
    pub async fn parse_json(&self, bytes: &[u8]) -> Result<Value, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.enter(self.host).await?;
        let host = self.host;
        state.budget.check(host)?;
        let mut frame = state.budget.reserve(host, Resource::Frames, 1)?;
        let heap = pin!(self.heap(&mut frame, &mut state.heap)).await?;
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
            BuiltinStep::Throw(value) => Err(ExecutionError::Exception(value)),
            BuiltinStep::Error(kind) => {
                let value = pin!(jillclimb_bootstrap::guest_error(
                    host, &mut frame, heap, kind
                ))
                .await?;
                changes.mark();
                Err(ExecutionError::Exception(value))
            }
        };
        frame.charge_fuel(host, 0).await?;
        changes.publish(host, &mut frame)?;
        result
    }

    /// Install a trusted host API implemented in JavaScript. Its frames
    /// forward the active script or module and have no import identity of
    /// their own. Never install guest-supplied code as an adapter.
    pub async fn install_adapter<B>(
        &self,
        program: &Program<B>,
    ) -> Result<(), ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.enter(self.host).await?;
        program.admit(self.host, &mut state.budget)?;
        let adapter = pin!(
            state
                .programs
                .retain_adapter(self.host, &mut state.budget, program)
        )
        .await?;
        changes.mark();
        let result = pin!(self.drive(state, Entry::Adapter(adapter), changes)).await;
        state.finish(self.host, changes, result).await.map(|_| ())
    }

    /// Run a program and identify its result for a possible host grant.
    /// A primitive result yields `None`. Check that the program selects the
    /// intended object before authorizing any service or shared block.
    pub async fn execute_object<B>(
        &self,
        program: &Program<B>,
    ) -> Result<Option<ObjectHandle<'_>>, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        let value = pin!(self.execute(program)).await?;
        if let Value::Object(id) = value {
            Ok(Some(self.object_handle(id)))
        } else {
            Ok(None)
        }
    }

    /// Run verified instructions without consuming or reparsing the program.
    /// Concurrent or recursive calls on this realm fail immediately.
    /// For modules the result follows `execute_module`.
    pub async fn execute<B>(&self, program: &Program<B>) -> Result<Value, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.enter(self.host).await?;
        program.admit(self.host, &mut state.budget)?;
        let root = program.borrowed().ok_or(Fault::Capacity)?;
        let entry = match root.options().goal {
            Goal::Eval => return Err(Fault::InvalidState.into()),
            Goal::Script => Entry::Script(&root),
            Goal::Module => {
                jillclimb_modules::standalone(self.host, &mut state.budget, &root)?;
                let code = pin!(jillclimb_modules::retain(
                    self.host,
                    &mut state.budget,
                    &mut state.programs,
                    &root
                ))
                .await?;
                changes.mark();
                let heap = pin!(self.heap(&mut state.budget, &mut state.heap)).await?;
                let instance = pin!(Instance::instantiate(
                    self.host,
                    &mut state.budget,
                    heap,
                    &mut state.environments,
                    &state.programs,
                    code,
                ))
                .await?;
                Entry::Module(instance)
            }
        };
        let result = pin!(self.drive(state, entry, changes)).await;
        state.finish(self.host, changes, result).await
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
        programs: &[Program<B>],
        loader: &L,
    ) -> Result<Value, ModuleError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy.into());
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.enter(self.host).await?;
        let host = self.host;
        let linked =
            pin!(self.link_modules(state, Root::Entry(root), programs, loader, changes)).await;
        let modules = match linked {
            Ok(modules) => modules,
            Err(LinkError::Guest(kind)) => {
                pin!(state.budget.charge_fuel(host, 0)).await?;
                return Err(ModuleError::Link(kind));
            }
            Err(LinkError::Fault(error)) => return Err(error.into()),
        };
        let result = pin!(self.evaluate_modules(state, modules, changes)).await;
        Ok(state.finish(host, changes, result).await?)
    }

    /// Both entry points use the same postorder, including abrupt completion
    /// and release of the link scratch before publishing guest results.
    async fn evaluate_modules<S>(
        &self,
        state: &mut State<H>,
        mut modules: Evaluation<S>,
        changes: &mut Changes,
    ) -> Result<Value, ExecutionError<H::Error>>
    where
        S: AsRef<[jillclimb_module_graph::ModuleSlot]> + Send,
    {
        let host = self.host;
        let linked = modules.linked().is_some();
        if linked {
            pin!(
                state
                    .modules
                    .register(host, &mut state.budget, &state.programs, &mut modules)
            )
            .await?;
        }
        let mut result = Ok(Value::Undefined);
        while let Some((key, instance)) = modules.next_module(host, &mut state.budget)? {
            if linked {
                let dependency = instance.code() != modules.entry().code();
                let cycle = modules.cycle(key)?;
                result = pin!(self.visit_module(state, instance, cycle, dependency, changes)).await;
            } else {
                result = pin!(self.drive(state, Entry::Module(instance), changes)).await;
            }
            if let Err(error) = &result {
                if linked && let ExecutionError::Exception(reason) = error {
                    // An abrupt DFS exit also fails intermediate cycle
                    // roots. Unvisited siblings remain available for import.
                    let mut parent = modules.node(key)?.parent;
                    while let Some(key) = parent {
                        state.budget.charge(host, Resource::Fuel, 1)?;
                        let node = modules.node(key)?;
                        parent = node.parent;
                        let code = node.code;
                        let prior = state.modules.begin(
                            host,
                            &mut state.budget,
                            code,
                            modules.cycle(key)?,
                            parent.is_some(),
                        )?;
                        if matches!(prior, Stage::Linked) {
                            state.modules.update(
                                host,
                                &mut state.budget,
                                code,
                                Stage::Failed(*reason),
                            )?;
                            state.programs.evaluated(code, Err(*reason))?;
                        }
                    }
                }
                break;
            }
        }
        modules.finish(&mut state.budget)?;
        result
    }

    /// Siblings start in DFS order. Only modules with pending dependencies
    /// defer their bodies. A back edge in the same cycle is never a wait.
    async fn visit_module(
        &self,
        state: &mut State<H>,
        instance: Instance,
        cycle: CodeId,
        dependency: bool,
        changes: &mut Changes,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let host = self.host;
        let code = instance.code();
        let stage = state
            .modules
            .begin(host, &mut state.budget, code, cycle, dependency)?;
        if !matches!(stage, Stage::Linked) {
            let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
            return match state.modules.prior(
                host,
                &mut state.budget,
                code,
                heap,
                &state.environments,
                dependency,
            )? {
                Prior::Throw(reason) => Err(ExecutionError::Exception(reason)),
                Prior::Return(id) => Ok(id.map_or(Value::Undefined, Value::Object)),
            };
        }
        let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
        let readiness =
            state
                .modules
                .dependencies(host, &mut state.budget, code, heap, &state.environments)?;
        let (stage, result) = match readiness {
            Readiness::Waiting => {
                let id = pin!(jillclimb_module_state::defer(
                    host,
                    &mut state.budget,
                    heap,
                    &mut state.environments,
                    instance
                ))
                .await?;
                (Stage::Waiting(Default::default()), Ok(Value::Object(id)))
            }
            Readiness::Rejected(reason) => (Stage::Failed(reason), Err(reason)),
            Readiness::Ready => {
                match pin!(self.drive(state, Entry::Module(instance), changes)).await {
                    Ok(value @ Value::Object(_)) => (Stage::Running(Default::default()), Ok(value)),
                    Ok(Value::Undefined) => (Stage::Done, Ok(Value::Undefined)),
                    Ok(_) => return Err(Fault::InvalidState.into()),
                    Err(ExecutionError::Exception(reason)) => (Stage::Failed(reason), Err(reason)),
                    Err(error) => return Err(error),
                }
            }
        };
        state.modules.update(host, &mut state.budget, code, stage)?;
        state.programs.evaluated(code, result.map(|_| ()))?;
        result.map_err(ExecutionError::Exception)
    }

    /// The dependency's completion reaction releases ready parents in the
    /// same turn. A parent's own await can still suspend independently.
    async fn advance_modules(
        &self,
        state: &mut State<H>,
        changes: &mut Changes,
    ) -> Result<(), ExecutionError<H::Error>> {
        let host = self.host;
        let mut rejections = jillclimb_module_state::Rejections::default();
        let mut index = 0;
        while let Some(jillclimb_module_state::Active {
            code,
            stage,
            internal,
        }) = state.modules.next(host, &mut state.budget, &mut index)?
        {
            let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
            let id = state
                .environments
                .module_evaluation(code.0, || state.budget.charge(host, Resource::Fuel, 1))?
                .ok_or(Fault::InvalidState)?;
            if let Some(result) = jillclimb_module_state::promise(heap, id)?.result() {
                if matches!(stage, Stage::Running(_))
                    && let Settlement::Rejected(reason) = result
                {
                    pin!(self.reject_parents(state, code, reason, &mut rejections)).await?;
                }
                if internal {
                    jillclimb_module_state::observe(
                        state.heap.as_mut().ok_or(Fault::InvalidState)?,
                        id,
                    )?;
                }
                state
                    .modules
                    .update(host, &mut state.budget, code, Stage::Done)?;
                continue;
            }
            if matches!(stage, Stage::Running(_)) {
                continue;
            }
            let completion = match state.modules.dependencies(
                host,
                &mut state.budget,
                code,
                heap,
                &state.environments,
            )? {
                Readiness::Waiting => continue,
                Readiness::Rejected(reason) => Err(reason),
                Readiness::Ready => {
                    let instance = Instance::existing(
                        host,
                        &mut state.budget,
                        &state.environments,
                        &state.programs,
                        code,
                    )?;
                    let outcome = pin!(self.drive(state, Entry::Module(instance), changes)).await;
                    match outcome {
                        Ok(Value::Object(top)) if top == id => {
                            state.modules.update(
                                host,
                                &mut state.budget,
                                code,
                                Stage::Running(Default::default()),
                            )?;
                            continue;
                        }
                        Ok(Value::Undefined) => Ok(()),
                        Ok(_) => return Err(Fault::InvalidState.into()),
                        Err(ExecutionError::Exception(reason)) => Err(reason),
                        Err(error) => return Err(error),
                    }
                }
            };
            if let Err(reason) = completion {
                pin!(self.reject_parents(state, code, reason, &mut rejections)).await?;
            }
            let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
            pin!(jillclimb_module_state::settle(
                host,
                &mut state.budget,
                heap,
                &mut state.jobs,
                id,
                completion,
            ))
            .await?;
            if internal {
                jillclimb_module_state::observe(heap, id)?;
            }
            state
                .modules
                .update(host, &mut state.budget, code, Stage::Done)?;
        }
        Ok(())
    }

    /// Settle parents before a sibling can enqueue another reaction.
    /// Retire each parent at its normal postorder position. A cycle root's
    /// rejection must not exclude siblings already ready in this turn.
    async fn reject_parents(
        &self,
        state: &mut State<H>,
        code: CodeId,
        reason: Value,
        walk: &mut jillclimb_module_state::Rejections,
    ) -> Result<(), Fault<H::Error>> {
        let host = self.host;
        walk.start(code);
        loop {
            let next = pin!(
                state
                    .modules
                    .next_rejected_parent(host, &mut state.budget, walk)
            )
            .await?;
            let Some(parent) = next else { return Ok(()) };
            let id = state
                .environments
                .module_evaluation(parent.0, || state.budget.charge(host, Resource::Fuel, 1))?
                .ok_or(Fault::InvalidState)?;
            let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
            // Shared ancestors and repeated requests keep the first error.
            if jillclimb_module_state::promise(heap, id)?
                .result()
                .is_none()
            {
                pin!(jillclimb_module_state::settle(
                    host,
                    &mut state.budget,
                    heap,
                    &mut state.jobs,
                    id,
                    Err(reason)
                ))
                .await?;
            }
        }
    }

    async fn link_modules<B, L>(
        &self,
        state: &mut State<H>,
        root: Root,
        programs: &[Program<B>],
        loader: &L,
        changes: &mut Changes,
    ) -> Result<Evaluation<L::ModuleBuffer>, LinkError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let host = self.host;
        let (plan, mut memory) = pin!(Plan::prepare(
            host,
            &mut state.budget,
            root,
            programs,
            loader
        ))
        .await?;
        changes.mark();
        let heap = pin!(self.heap(&mut memory, &mut state.heap)).await?;
        Ok(pin!(plan.instantiate(
            host,
            memory,
            heap,
            &mut state.environments,
            &mut state.programs
        ))
        .await?)
    }

    /// Check the callee's owner before entering the guest. The receiver,
    /// arguments and result use guest values local to this instance.
    pub async fn call_object(
        &self,
        callee: ObjectHandle<'_>,
        receiver: Value,
        args: &[Value],
    ) -> Result<Value, ExecutionError<H::Error>> {
        let callee = self.local_object(callee)?;
        pin!(self.call(callee, receiver, args)).await
    }

    /// Invoke a guest function by slot. The caller must ensure the callee,
    /// receiver and arguments originate in this instance, since raw guest
    /// slots have no owner information. The original program may be gone.
    pub async fn call(
        &self,
        callee: ObjectId,
        receiver: Value,
        args: &[Value],
    ) -> Result<Value, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.enter(self.host).await?;
        let host = self.host;
        state.budget.check(host)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        heap.kind(callee)?;
        jillclimb_extension::check_inputs(
            host,
            &mut state.budget,
            heap,
            &state.integers,
            receiver,
            args,
        )?;
        let call = Invocation {
            callee,
            receiver,
            new_target: None,
            destination: None,
        };
        let result = pin!(self.drive(state, Entry::Call(call, args), changes)).await;
        state.finish(host, changes, result).await
    }

    /// Poll the earliest atomic timeout once, using the executing host's
    /// UTC clock. Ties follow registration order. A due wait resolves to
    /// "timed-out" and its reactions enter the usual Promise job queue.
    pub async fn poll_timeout(&self) -> Result<Timeout, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, changes)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        let host = self.host;
        if let Err(stop) = state.budget.poll(host) {
            return Err(ExecutionError::Fault(stop.fault()));
        }
        loop {
            let Some(heap) = state.heap.as_ref() else {
                return Ok(Timeout::Idle);
            };
            let next = pin!(jillclimb_atomics_wait::poll(
                host,
                &mut state.budget,
                heap,
                self.agent.as_ref()
            ))
            .await?;
            let promise = match next {
                NextTimeout::Idle => return Ok(Timeout::Idle),
                NextTimeout::PendingAt(at) => return Ok(Timeout::PendingAt(at)),
                NextTimeout::Due(id) => id,
            };
            if pin!(self.deliver(state, changes, promise, Reason::Timeout)).await? {
                return Ok(Timeout::Fired);
            }
            // A remote notification won during suspension. Its timer
            // is no longer eligible. Look for the next deadline.
        }
    }

    async fn deliver(
        &self,
        state: &mut State<H>,
        changes: &mut Changes,
        promise: ObjectId,
        reason: Reason,
    ) -> Result<bool, ExecutionError<H::Error>> {
        let host = self.host;
        let Some(heap) = state.heap.as_mut() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        let text = jillclimb_atomics_wait::message(reason);
        pin!(heap.reserve(host, &mut state.budget, 1, text.len())).await?;
        let mut cx = jillclimb_atomics_wait::Context {
            host,
            budget: &mut state.budget,
            heap,
            buffers: &state.buffers,
            agent: self.agent.as_ref(),
        };
        changes.mark();
        let Some(callee) = pin!(cx.wake(promise, reason)).await? else {
            cx.budget.charge_fuel(host, 0).await?;
            changes.publish(host, cx.budget)?;
            return Ok(false);
        };
        let message = cx.heap.intern_str(host, cx.budget, text)?;
        let call = Invocation {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            destination: None,
        };
        let args = [Value::String(message)];
        let result = pin!(self.drive(state, Entry::Call(call, &args), changes)).await?;
        if result != Value::Undefined {
            return Err(Fault::InvalidState.into());
        }
        state.finish(host, changes, Ok(result)).await.map(|_| true)
    }

    /// Inspect a dynamic load only if it is at the head of the job queue.
    /// The loader must still authorize the actual request when it runs.
    pub fn pending_module<T>(
        &self,
        read: impl FnOnce(DynamicRequest<'_>) -> T,
    ) -> Result<Option<T>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.check(self.host)?;
        let Some(import) = jillclimb_module_jobs::pending(&state.jobs, self.imports)? else {
            return Ok(None);
        };
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        let request = jillclimb_module_jobs::request(&state.programs, heap, import)?;
        let result = read(request);
        state.budget.check(self.host)?;
        Ok(Some(result))
    }

    /// Authorize and execute one dynamic load at the head of the FIFO.
    /// Returns false if the next job is an ordinary reaction or absent.
    /// In that case, try [`Self::run_next_job`] to advance the queue.
    /// Guest load and evaluation errors reject the original import promise.
    pub async fn run_next_module_job<B, L>(
        &self,
        programs: &[Program<B>],
        loader: &L,
    ) -> Result<bool, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, changes) = lease.edit().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.budget.check(host)?;
        let Some(import) = jillclimb_module_jobs::pending(&state.jobs, self.imports)? else {
            return Ok(false);
        };
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        state.budget.enter(host).await?;
        let resolved = pin!(jillclimb_module_jobs::resolve(
            host,
            &mut state.budget,
            jillclimb_module_jobs::Registry {
                programs: &state.programs,
                modules: &state.modules
            },
            heap,
            import,
            programs,
            loader
        ))
        .await?;
        let action = match resolved {
            Dispatch::Cached(result) => Dispatch::Cached(result),
            Dispatch::Reject(kind) => Dispatch::Reject(kind),
            Dispatch::Load(root) => {
                match pin!(self.link_modules(state, Root::Import(root), programs, loader, changes))
                    .await
                {
                    Ok(modules) => Dispatch::Load(modules),
                    Err(LinkError::Guest(kind)) => Dispatch::Reject(kind),
                    Err(LinkError::Fault(error)) => return Err(error.into()),
                }
            }
        };
        changes.mark();
        if state.jobs.pop(host, &mut state.budget)? != Some(Job::Import(import)) {
            return Err(Fault::InvalidState.into());
        }
        let result = match action {
            Dispatch::Cached(load) => {
                let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
                match state.modules.prior(
                    host,
                    &mut state.budget,
                    load.code,
                    heap,
                    &state.environments,
                    false,
                )? {
                    Prior::Throw(reason) => Err(reason),
                    Prior::Return(evaluation) => load.result.map(|namespace| ModuleResult {
                        namespace,
                        evaluation,
                    }),
                }
            }
            Dispatch::Reject(kind) => {
                let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
                Err(pin!(jillclimb_bootstrap::guest_error(
                    host,
                    &mut state.budget,
                    heap,
                    kind
                ))
                .await?)
            }
            Dispatch::Load(modules) => {
                let namespace = modules.namespace().ok_or(Fault::InvalidState)?;
                let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
                let ObjectKind::ModuleNamespace { program, .. } = heap.kind(namespace)? else {
                    return Err(Fault::InvalidState.into());
                };
                let result = match pin!(self.evaluate_modules(state, modules, changes)).await {
                    Ok(Value::Undefined) => Ok(ModuleResult {
                        namespace,
                        evaluation: None,
                    }),
                    Ok(Value::Object(id)) => Ok(ModuleResult {
                        namespace,
                        evaluation: Some(id),
                    }),
                    Ok(_) => return Err(Fault::Unsupported.into()),
                    Err(ExecutionError::Exception(value)) => Err(value),
                    Err(error) => return Err(error),
                };
                if state.programs.shared(CodeId(program))?.is_none() {
                    state.programs.record_load(
                        host,
                        &mut state.budget,
                        CodeId(program),
                        CodeId(import.referrer),
                        import.name,
                        result.map(|module| module.namespace),
                    )?;
                }
                result
            }
        };
        let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
        pin!(jillclimb_module_jobs::deliver(
            host,
            &mut state.budget,
            heap,
            &mut state.jobs,
            import.promise,
            result
        ))
        .await?;
        state.budget.charge_fuel(host, 0).await?;
        changes.publish(host, &mut state.budget)?;
        Ok(true)
    }

    /// Observe a realm-local Promise without invoking guest methods or
    /// advancing any jobs. Pending returns None. Rejection returns the
    /// original guest exception. An async module fulfills with undefined.
    pub fn promise_result(
        &self,
        object: ObjectId,
    ) -> Result<Option<Value>, ExecutionError<H::Error>> {
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let (state, _) = lease.edit().ok_or(Fault::InvalidState)?;
        state.budget.check(self.host)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        let ObjectKind::Promise(promise) = heap.kind(object)? else {
            return Err(Fault::InvalidState.into());
        };
        state.budget.check(self.host)?;
        match promise.result() {
            None => Ok(None),
            Some(Settlement::Fulfilled(value)) => Ok(Some(value)),
            Some(Settlement::Rejected(reason)) => Err(ExecutionError::Exception(reason)),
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
        let Some(mut lease) = WriteLease::new(&self.state, self) else {
            return Err(ExecutionError::Busy);
        };
        let Some((state, changes)) = lease.edit() else {
            return Err(ExecutionError::Fault(Fault::InvalidState));
        };
        if let Err(stop) = state.budget.poll(self.host) {
            return Err(ExecutionError::Fault(stop.fault()));
        }
        if state.jobs.ready() == 0 {
            let Some(agent) = self.agent.as_ref() else {
                return Ok(false);
            };
            let token = match pin!(agent.next(self.host, &mut state.budget, Delivery::Remote)).await
            {
                Ok(Some(token)) => token,
                Ok(None) => return Ok(false),
                Err(fault) => return Err(ExecutionError::Fault(fault.widen())),
            };
            return pin!(self.deliver(state, changes, ObjectId::new(token.get()), Reason::Notify))
                .await;
        }
        if let Some(jillclimb_jobs::Queued {
            job: Job::Import(_),
            ..
        }) = state.jobs.peek()?
        {
            return Err(Fault::MissingCapability(Capability::ModuleLoader).into());
        }
        state.budget.enter(self.host).await?;
        let result = pin!(self.drive(state, Entry::Job, changes)).await;
        if result.is_ok() {
            pin!(self.advance_modules(state, changes)).await?;
        }
        state.finish(self.host, changes, result).await.map(|_| true)
    }

    async fn drive(
        &self,
        state: &mut State<H>,
        entry: Entry<'_>,
        changes: &mut Changes,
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
        let mut code = state.budget.reserve(host, Resource::MemoryBytes, memory)?;
        let mut json = jillclimb_json_builtin::WorkScope::new(&mut code);
        let (budget, work) = json.split();
        let mut capturing = state.jobs.capture()?;
        let mut stores = Stores {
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
        let mut flow = pin!(entry.start(host, &mut stack, &mut stores, changes)).await?;
        loop {
            // Dispatch finishes the same invocation. Do not introduce
            // another credit or cancellation poll after entering the frame.
            if !matches!(flow, Flow::Call(CallAction::Dispatch(..))) {
                pin!(stack.budget().fuel(host, 0))
                    .await
                    .map_err(jillclimb_policy::Stop::fault)?;
                if let Err(fault) = stack.budget().check(host) {
                    return Err(ExecutionError::Fault(fault));
                }
            }
            // Dispatch and suspension can pop the issuing frame. Transparent
            // native calls leave their defining caller on the stack.
            let source = if stack.is_empty() {
                None
            } else {
                stack.top()?.context.source()
            };
            // One pending dispatch result avoids duplicating large temporaries
            // for each handler in an unoptimized native frame.
            let next = match flow {
                Flow::Run => pin!(self.guest(&mut stack, root, &mut stores, changes)).await,
                Flow::Call(action) => {
                    pin!(stores.call(host, &mut stack, &state.modules, changes, action)).await
                }
                Flow::Async(action) => {
                    changes.mark();
                    let mut functions = jillclimb_vm_async::Functions {
                        host,
                        heap: stores.heap.as_mut().ok_or(Fault::InvalidState)?,
                        jobs: stores.jobs,
                        programs: stores.programs,
                        suspensions: &mut state.suspensions,
                    };
                    pin!(functions.run(&mut stack, action)).await
                }
                Flow::Generator(action) => {
                    changes.mark();
                    let mut generators = jillclimb_vm_generator::Generators {
                        host,
                        heap: stores.heap.as_mut().ok_or(Fault::InvalidState)?,
                        programs: stores.programs,
                        suspensions: &mut state.suspensions,
                    };
                    pin!(generators.run(&mut stack, action)).await
                }
                Flow::Dynamic(call) => {
                    let heap = stores.heap.as_mut().ok_or(Fault::InvalidState)?;
                    changes.mark();
                    let code = jillclimb_vm_call::DynamicCode {
                        root,
                        programs: stores.programs,
                        staged: &mut staged,
                    };
                    pin!(call.run(host, &mut stack, heap, stores.environments, code)).await
                }
                Flow::Error(error) => {
                    pin!(self.throw(stack.budget(), stores.heap, changes, error)).await
                }
                Flow::Complete(dst, result) => {
                    if stack.is_empty() {
                        return entry.finish(host, stack.budget(), &mut stores, &staged, result);
                    }
                    pin!(stores.resume(host, &mut stack, root, dst, result)).await
                }
            };
            flow = next?;
            if stores.jobs.needs_source() {
                pin!(jillclimb_vm_call::ActiveSource::publish(
                    source,
                    host,
                    &mut stack,
                    root,
                    stores.programs,
                    stores.jobs
                ))
                .await?;
            }
        }
    }

    async fn throw(
        &self,
        budget: &mut Budget,
        heap: &mut Option<Heap<H>>,
        changes: &mut Changes,
        error: GuestError,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let heap = pin!(self.heap(budget, heap)).await?;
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
        changes: &mut Changes,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let Stores {
            programs,
            heap,
            environments,
            integers,
            buffers,
            jobs,
            ..
        } = stores;
        if let Some(heap) = heap.as_mut() {
            stack.top()?.context.activate(heap, environments)?;
        }
        loop {
            let View {
                budget,
                context,
                registers: slots,
                arguments,
            } = stack.top()?;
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
                match Action::select(instruction, slots, arguments, &program, heap.as_ref()) {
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
                    match pin!(jillclimb_modules::import_meta(
                        host, budget, heap, programs, code
                    ))
                    .await
                    {
                        Ok(value) => Step::Write(dst, value),
                        Err(error) => return Err(error),
                    }
                }
                Action::Park => return Ok(Flow::Generator(Generator::Park)),
                Action::Await(value) => {
                    if context.async_body.is_none() && context.generator.is_none() {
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
                Action::Heap(op) => {
                    let heap = pin!(self.heap(budget, heap)).await?;
                    changes.mark();
                    // Closures, templates and allowed import calls share
                    // the executing script's realm-local code identity.
                    if context.code.is_none()
                        && (matches!(
                            instruction,
                            Instruction::Closure { .. }
                                | Instruction::NamedClosure { .. }
                                | Instruction::DerivedClosure { .. }
                                | Instruction::DefineMethod { .. }
                                | Instruction::Template { .. }
                        ) || (matches!(instruction, Instruction::ImportCall { .. })
                            && self.imports))
                    {
                        let original = root.ok_or(Fault::InvalidState)?;
                        context.code = Some(pin!(programs.retain(host, budget, original)).await?);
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
                        imports: self.imports,
                        active: &program,
                        retained: programs,
                        context,
                    };
                    match pin!(op.run(bindings, code, arguments, integers, buffers, jobs)).await {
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
                    return Flow::call(host, stack, heap.as_ref(), instruction, target, args);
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
    One(ObjectId),
    Multiple,
}

/// A live object identity for authorizing host services. Borrowing a
/// nonzero-sized field prevents the instance from moving or its address
/// from being reused while a handle is live, even across different hosts.
#[derive(Clone, Copy, Debug, Eq)]
pub struct ObjectHandle<'r> {
    owner: &'r u32,
    id: ObjectId,
}

impl ObjectHandle<'_> {
    /// Raw guest slot, with no owner information. To recover this identity
    /// after restore, authenticate the slot alongside its snapshot.
    pub const fn id(self) -> ObjectId {
        self.id
    }
}

impl PartialEq for ObjectHandle<'_> {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.owner, other.owner) && self.id == other.id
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
    Call(Invocation, &'a [Value]),
    Job,
}

impl Entry<'_> {
    /// Keep initial frame setup separate from the dispatch loop.
    async fn start<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        stores: &mut Stores<'_, H>,
        changes: &mut Changes,
    ) -> Result<Flow, ExecutionError<H::Error>>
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
                let mut calls = stores.calls(host)?;
                changes.mark();
                return pin!(calls.start(stack, target, CallArgs::Ready(Arguments::Values(args))))
                    .await
                    .map_err(ExecutionError::Fault);
            }
            Self::Job => {
                let mut calls = stores.calls(host)?;
                let started = pin!(calls.start_job(stack, || changes.mark())).await?;
                return started.ok_or(ExecutionError::JobCallLimit);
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
            let jillclimb_environment::ScopeKind::Module(binding) =
                stores.environments.kind(module.scope())?
            else {
                return Err(Fault::InvalidState.into());
            };
            Ok(Flow::Async(Async::Start(binding.evaluation())))
        } else {
            Ok(Flow::Run)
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
        let value = result.map_err(ExecutionError::Exception)?;
        if let Entry::Module(module) = self {
            if !module.has_tla() {
                return Ok(Value::Undefined);
            }
            let Value::Object(promise) = value else {
                return Err(Fault::InvalidState.into());
            };
            let jillclimb_environment::ScopeKind::Module(binding) =
                stores.environments.kind(module.scope())?
            else {
                return Err(Fault::InvalidState.into());
            };
            if let Some(existing) = binding.evaluation() {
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

impl<H: Runtime> Retirement<State<H>> for Realm<'_, H> {
    fn stopped(&self, state: &State<H>) -> bool {
        self.agent.is_some() && state.budget.status::<Infallible>().is_err()
    }

    fn retire(&self) {
        if let Some(agent) = &self.agent {
            agent.retire();
        }
    }
}

struct State<H: Runtime> {
    budget: Budget,
    heap: Option<Heap<H>>,
    environments: Environments<H>,
    programs: Programs<H>,
    modules: Modules<H>,
    jobs: Jobs<H>,
    suspensions: Suspensions<H, Activation>,
    integers: BigInts<H>,
    buffers: Buffers<H>,
    collections: Collections<H>,
}

impl<H: Runtime> State<H> {
    fn new(policy: &Policy) -> Self {
        Self {
            budget: Budget::new(policy),
            heap: None,
            environments: Environments::<H>::new(),
            programs: Programs::new(),
            modules: Modules::new(),
            jobs: Jobs::new(),
            suspensions: Suspensions::<H, Activation>::new(),
            integers: BigInts::new(),
            buffers: Buffers::new(),
            collections: Collections::<H>::new(),
        }
    }

    fn visit_rejections(
        &mut self,
        host: &H,
        mut visit: impl FnMut(ObjectId) -> ControlFlow<()>,
    ) -> Result<(), Fault<Infallible>> {
        self.budget
            .poll(host)
            .map_err(jillclimb_policy::Stop::fault)?;
        let Some(heap) = &self.heap else {
            return Ok(());
        };
        for index in 0..heap.slot_count_compact()? {
            self.budget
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
        self.budget
            .poll(host)
            .map_err(jillclimb_policy::Stop::fault)
    }

    async fn restore<R>(
        &mut self,
        host: &H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (mut input, budget) = Decoder::realm(host, reader, checkpoint, policy)?;
        self.budget = budget;
        let secondary = input.named_flag("secondary_realms")?;
        if secondary {
            jillclimb_realm_permission::authorize(host, &mut self.budget).map_err(Fault::widen)?;
        }
        pin!(self.restore_heap(host, &mut input)).await?;
        if secondary != self.heap.as_ref().is_some_and(Heap::has_secondary) {
            return Err(SnapshotRecordError::RealmFlag.into());
        }
        pin!(self.restore_links(host, &mut input)).await?;
        self.finish_restore(host, input, secondary)
    }

    /// Reconcile every charge before reading EOF and checking the last grant.
    fn finish_restore<R>(
        &mut self,
        host: &H,
        input: Decoder<'_, H, R>,
        secondary: bool,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.reconcile(&self.budget)?;
        input.finish()?;
        if secondary {
            // Host storage and the reader's EOF check may revoke a grant.
            jillclimb_realm_permission::authorize(host, &mut self.budget).map_err(Fault::widen)?;
        }
        self.buffers.authorize_shared(host, &mut self.budget)?;
        if secondary {
            // A shared binding callback may withdraw permission to publish
            // the child and its queued jobs after the EOF check.
            jillclimb_realm_permission::authorize(host, &mut self.budget).map_err(Fault::widen)?;
        }
        Ok(())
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
        self.programs = pin!(Programs::read_snapshot(host, &mut self.budget, input)).await?;
        let programs = &self.programs;
        self.integers = pin!(BigInts::read_snapshot(host, &mut self.budget, input)).await?;
        self.buffers = pin!(Buffers::read_snapshot(host, &mut self.budget, input)).await?;
        let valid_bigint = |id| self.integers.contains(id);
        if input.heap_present()? {
            self.collections = pin!(Collections::<H>::read_snapshot(
                host,
                &mut self.budget,
                input
            ))
            .await?;
            let mut heap = pin!(Heap::stage_snapshot(
                host,
                &mut self.budget,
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
            let timers = jillclimb_buffer_snapshot::validate(input, &heap, &self.buffers)?;
            self.jobs = pin!(jillclimb_job_snapshot::read_snapshot(
                host,
                &mut self.budget,
                input,
                &mut heap,
                timers,
                jillclimb_job_snapshot::Links {
                    valid_bigint,
                    resolve: |id| programs.script_or_module(id)
                },
                |input, heap, id| jillclimb_constructors::is_constructor_with(
                    heap,
                    &self.programs,
                    heap.constructor_target(id)?,
                    || { input.check() }
                ),
            ))
            .await?;
            self.heap = Some(heap);
        } else if self.buffers.count() != 0 {
            return Err(SnapshotError::Invalid);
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
        let programs = &self.programs;
        let heap = self.heap.as_ref();
        jillclimb_modules::check_meta(input, programs, heap)?;
        let valid_value = |value| match value {
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => Ok(true),
            Value::Object(_) | Value::String(_) | Value::Symbol(_) => {
                heap.ok_or(Fault::InvalidState)?.check_value(value)?;
                Ok(true)
            }
            Value::BigInt(id) => Ok(self.integers.contains(id)),
        };
        jillclimb_modules::check_loads(input, programs, heap, valid_value)?;
        let mut remaining_modules = input.expected(Resource::Modules);
        self.environments = pin!(Environments::<H>::read_linked_snapshot(
            host,
            &mut self.budget,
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
            self.modules = pin!(Modules::read_snapshot(host, &mut self.budget, input)).await?;
            self.modules.validate(
                input,
                programs,
                heap.ok_or(SnapshotError::Invalid)?,
                &self.environments,
                valid_value,
            )?;
        }
        self.environments
            .check_realm_scopes(input, |input, binding| {
                let code = CodeId(binding.program());
                if self.modules.stage(code, || input.check())?.is_some() {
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
            &self.environments,
            &self.modules,
            &self.jobs,
            heap,
        )?;
        // Captures can refer forward to bindings decoded after the heap.
        // Check scope IDs only after both tables exist, before publication.
        if let Some(heap) = heap {
            self.collections.validate(
                input,
                |owner, id| {
                    Ok(matches!(heap.kind(owner)?, ObjectKind::Collection(found) if found == id))
                },
                valid_value,
                |id| Ok(heap.symbol_key(id)?.is_none()),
            )?;
            jillclimb_template::check_snapshot(input, heap, programs)?;
        }
        if let Some(heap) = &mut self.heap {
            jillclimb_arguments::check_snapshot(input, heap, &self.environments, programs)?;
        }
        Ok(())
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
        let Some(slots) = self.heap.as_ref().map(Heap::slot_count).transpose()? else {
            return if frames == 0 {
                Ok(())
            } else {
                Err(SnapshotError::Invalid)
            };
        };
        let programs = &self.programs;
        let mut owners = jillclimb_activation_snapshot::Coverage::new(frames);
        for index in 0..slots {
            let heap = self.heap.as_ref().ok_or(SnapshotError::Invalid)?;
            let Some(kind) = self.check_restored_slot(input, heap, index)? else {
                continue;
            };
            owners = owners.claim(kind).ok_or(SnapshotError::Invalid)?;
            if let ObjectKind::RegExp { source, flags, .. } = kind {
                let key = jillclimb_regexp_snapshot::key(heap.string(flags)?)
                    .ok_or(SnapshotError::Invalid)?;
                let heap = self.heap.as_mut().ok_or(SnapshotError::Invalid)?;
                if !heap.claim_pattern(source, key)? {
                    continue;
                }
                pin!(jillclimb_regexp_snapshot::check(
                    host,
                    &mut self.budget,
                    input,
                    heap.string(source)?,
                    heap.string(flags)?,
                ))
                .await?;
            } else {
                self.check_restored_object(input, heap, index, kind)?;
            }
        }
        if !owners.complete() {
            return Err(SnapshotError::Invalid);
        }
        let heap = self.heap.as_ref().ok_or(SnapshotError::Invalid)?;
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
                jobs: &self.jobs,
                heap,
                programs,
                environments: &self.environments,
                integers: &self.integers,
            };
            let parked = pin!(links.read(host, &mut self.budget, input)).await?;
            let heap = self.heap.as_mut().ok_or(SnapshotError::Invalid)?;
            for at in 0..parked.len() {
                input.check()?;
                let frame = parked.entry(at).map_err(Fault::widen)?;
                for &value in frame.registers {
                    input.check()?;
                    if let Value::Object(id) = value
                        && !heap.claim_parked_token(id)?
                    {
                        return Err(SnapshotError::Invalid);
                    }
                }
            }
            self.suspensions = parked;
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
                .environments
                .environment(scope)
                .map_err(SnapshotError::link)?;
            if !self.environments.is_global(global)? || self.environments.realm(global)? != realm {
                return Err(SnapshotError::Invalid);
            }
        }

        if let Some((owner, id)) = heap.export_at(index)? {
            SnapshotError::require_link(self.environments.owns_export(owner, id))?;
        }
        if let Some(binding) = heap.private_at(index)? {
            jillclimb_vm_private::check_binding(binding, heap, &self.environments, &self.programs)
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
        let programs = &self.programs;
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
            && self.collections.snapshot_owner(id)?.index() != index
        {
            return Err(SnapshotError::Invalid);
        }
        // A cursor can only capture an owner already present in
        // the heap, even at both endpoints of its traversal.
        if let ObjectKind::CollectionIterator(cursor) = kind
            && self.collections.snapshot_iterator_owner(cursor)?.index() >= index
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
                .environments
                .environment(environment)
                .map_err(SnapshotError::link)?;
            let realm = self.environments.realm(scope)?;
            if realm != heap.realm_of(ObjectId::new(index))?
                || (realm != RealmId::PRIMARY
                    && programs.borrowed(CodeId(program))?.options().goal == Goal::Module)
            {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }

    async fn finish(
        &mut self,
        host: &H,
        changes: &mut Changes,
        result: Result<Value, ExecutionError<H::Error>>,
    ) -> Result<Value, ExecutionError<H::Error>> {
        // Destruction of any temporary host-owned buffers may signal
        // cancellation. Check once more before exposing guest state.
        if matches!(result, Ok(_) | Err(ExecutionError::Exception(_))) {
            self.budget.charge_fuel(host, 0).await?;
            changes.publish(host, &mut self.budget)?;
        }
        result
    }
}

/// The frame stack owns the budget during execution. All entries and
/// callbacks share these same stores, with lazy heap initialization.
struct Stores<'a, H: Runtime> {
    heap: &'a mut Option<Heap<H>>,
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
    ) -> Result<Flow, Fault<H::Error>> {
        let mut view = stack.top()?;
        if let Some(heap) = self.heap.as_mut() {
            view.context.activate(heap, self.environments)?;
        }
        if matches!(view.context, Activation::Native(_)) {
            let mut calls = self.calls(host)?;
            pin!(calls.resume(stack, result)).await
        } else if let Some(reason) = self.complete_guest(host, root, &mut view, dst, result)? {
            finish_guest(host, stack, self, Err(reason))
        } else {
            Ok(Flow::Run)
        }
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
                let bounds = program
                    .bounds(context.function)
                    .ok_or(Fault::InvalidState)?;
                let Some(handler) = Handler::find(host, view.budget, &program, bounds, context.pc)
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
        modules: &Modules<H>,
        changes: &mut Changes,
        action: CallAction,
    ) -> Result<Flow, Fault<H::Error>> {
        let mut calls = self.calls(host)?;
        match action {
            CallAction::Checkpoint => pin!(calls.checkpoint(stack, modules.nested_jobs())).await,
            CallAction::Invoke(target, input) => {
                changes.mark();
                pin!(calls.start(stack, target, CallArgs::from(&input))).await
            }
            CallAction::Dispatch(kind, target) => pin!(calls.dispatch(stack, kind, target)).await,
            CallAction::Super(op) => {
                changes.mark();
                pin!(calls.derived(stack, op)).await
            }
        }
    }

    fn calls<'a>(&'a mut self, host: &'a H) -> Result<Calls<'a, H>, Fault<H::Error>> {
        Ok(Calls {
            host,
            heap: self.heap.as_mut().ok_or(Fault::InvalidState)?,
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
    Link(ErrorKind),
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
            Self::Link(kind) => write!(f, "module linking failed with {kind}"),
            Self::Execution(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for ModuleError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Link(_) => None,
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
pub enum ExecutionError<E> {
    Busy,
    /// `Realm::run_next_job` could not reserve a language call slot.
    /// Retry when the host can admit the queued job.
    JobCallLimit,
    Exception(Value),
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for ExecutionError<E> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E: fmt::Display> fmt::Display for ExecutionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("realm already in use"),
            Self::JobCallLimit => f.write_str("queued job needs a call slot"),
            Self::Exception(_) => f.write_str("uncaught JavaScript exception"),
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for ExecutionError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy | Self::JobCallLimit | Self::Exception(_) => None,
        }
    }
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
    if cursor.async_body.is_some() {
        return Ok(Flow::Async(Async::Finish(result)));
    }
    if cursor.generator.is_some() {
        return Ok(Flow::Generator(Generator::Finish(result)));
    }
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
            Ok(Flow::Complete(cursor.destination, Ok(value)))
        }
        Err(kind) => {
            // [[Construct]] creates return errors after restoring the
            // caller, which can be a foreign builtin or a super call.
            let heap = stores.heap.as_mut().ok_or(Fault::InvalidState)?;
            stack.top()?.context.activate(heap, stores.environments)?;
            Ok(Flow::error(kind))
        }
    }
}
