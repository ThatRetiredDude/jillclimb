//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]
#![forbid(unsafe_code)]

use core::cell::Cell;
use core::error::Error;
use core::fmt;
use core::pin::pin;

use atomics_wait::NextTimeout;
use bigint_store::{BigIntHost, BigInts};
use bootstrap::Pristine;
use buffers::{BufferHost, Buffers};
use builtin::BuiltinHost;
use bytecode::{FunctionId, FunctionKind, Goal, Instruction, Program, Register};
use call::{BuiltinStep, Call, ErrorKind};
use collection::{CollectionHost, Collections};
use cursor::Cursor;
use environment::{EnvironmentHost, Environments, SnapshotLink};
use extension::{ExtensionHost, ExtensionId, HostBinding, OrdinaryProperty};
use frames::{Arguments, Stack, View};
use functions::Invocation;
use handler::Handler;
use heap::{Heap, ObjectKind, ProxyKind};
use intrinsic::{Builtin, JsonMethod};
use jobs::{JobHost, Jobs};
use lexical::Bindings;
use module_graph::{Evaluation, LinkError, ModuleKey, ModuleLoader, Plan};
use modules::Instance;
use policy::{Budget, Fault, Limit, Policy, Resource};
use programs::{CodeId, Pending, ProgramHost, Programs};
use regexp_host::PatternHost;
use snapshot::{Checkpoint, Decoder, Encoder, Reader, SnapshotError, Writer};
use suspension::{SuspensionHost, Suspensions};
use value::{BigIntId, ObjectId, RealmId, StringId, Value};
use vm_call::{Activation, Async, CallArgs, Calls, Flow, Generator};
use vm_dynamic::DynamicHost;
use vm_flow::{Step, write};
use vm_step::Action;

const SNAPSHOT_VERSION: u32 = 12;

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime:
    BuiltinHost
    + ExtensionHost
    + EnvironmentHost
    + SuspensionHost<Activation>
    + ProgramHost
    + JobHost
    + BigIntHost
    + BufferHost
    + DynamicHost
    + CollectionHost
{
    type Lock<T>: Lock<T>;
}

/// An initially occupied slot. Both operations must be atomic with respect
/// to each other. The interpreter owns the state while the slot is vacant,
/// including during suspension. No lock guard lives across an await.
pub trait Lock<T> {
    fn occupied(value: T) -> Self;
    fn acquire(&self) -> Option<T>;
    fn release(&self, value: T);
}

impl<T> Lock<T> for Cell<Option<T>> {
    fn occupied(value: T) -> Self {
        Self::new(Some(value))
    }

    fn acquire(&self) -> Option<T> {
        self.take()
    }

    fn release(&self, value: T) {
        self.set(Some(value));
    }
}

/// One isolated guest instance. Cumulative execution charges survive calls.
pub struct Realm<'h, H: Runtime> {
    host: &'h H,
    template: Option<&'h Pristine<H>>,
    state: H::Lock<Option<State<H>>>,
}

impl<'h, H: Runtime> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self::with_state(host, State::new(policy))
    }

    fn with_state(host: &'h H, state: State<H>) -> Self {
        Self {
            host,
            template: None,
            state: H::Lock::occupied(Some(state)),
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
        let Some(lease) = Lease::new(&self.state) else {
            return Err(SnapshotError::Busy);
        };
        let State {
            budget,
            heap,
            environments,
            programs,
            jobs,
            integers,
            buffers,
            suspensions,
            collections,
        } = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let mut out = Encoder::with_suspensions(
            self.host,
            writer,
            budget,
            SNAPSHOT_VERSION,
            suspensions.len(),
        )?;
        out.flag(heap.as_ref().is_some_and(Heap::has_secondary))?;
        programs.write_snapshot(&mut out)?;
        integers.write_snapshot(&mut out)?;
        buffers.write_snapshot(&mut out)?;
        out.flag(heap.is_some())?;
        if let Some(heap) = heap {
            collections.write_snapshot(&mut out)?;
            heap.write_snapshot(&mut out)?;
            job_snapshot::write_snapshot(&mut out, heap, jobs)?;
        } else if jobs.capacity() != 0 || buffers.count() != 0 {
            return Err(Fault::InvalidState.into());
        }
        environments.write_snapshot(&mut out)?;
        if !suspensions.is_empty() {
            activation_snapshot::Links {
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

    /// Bind host services explicitly and validate a guest snapshot in
    /// isolation. Publish no realm until all sections and EOF are checked.
    pub async fn restore<R>(
        host: &'h H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: PatternHost,
        R: Reader,
    {
        let mut state = State::new(policy);
        pin!(state.restore(host, policy, checkpoint, reader)).await?;
        Ok(Self::with_state(host, state))
    }

    /// Inspect UTF-16 code units, including unpaired surrogates. The handle
    /// must originate in this realm. Execution stays excluded during the read.
    pub fn with_string<T>(
        &self,
        id: StringId,
        read: impl FnOnce(&[u16]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let Some(lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        Ok(read(heap.string(id)?))
    }

    /// Install a new binding on the global object or an ordinary object
    /// from this realm. Existing own properties cannot be replaced.
    pub async fn install(
        &self,
        parent: Option<ObjectId>,
        name: &str,
        binding: HostBinding,
    ) -> Result<ObjectId, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let heap = pin!(self.heap(&mut state.budget, &mut state.heap)).await?;
        let object = pin!(extension::install(
            self.host,
            &mut state.budget,
            heap,
            parent,
            name,
            binding,
        ))
        .await?;
        lease.dirty = true;
        state.budget.check(self.host)?;
        lease.dirty = false;
        Ok(object)
    }

    /// Explicitly bind a host function or revoke all its aliases with
    /// `None`. Use trusted object identities from this realm. Never take
    /// the service or the identity to authorize from an untrusted snapshot.
    pub fn bind_function(
        &self,
        object: ObjectId,
        service: Option<ExtensionId>,
    ) -> Result<(), ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_mut().ok_or(Fault::InvalidState)?;
        extension::bind(self.host, &mut state.budget, heap, object, service)?;
        lease.dirty = true;
        state.budget.check(self.host)?;
        lease.dirty = false;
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
        let Some(lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let integer = state.integers.get(id)?;
        Ok(read(integer.negative(), integer.limbs()))
    }

    /// Inspect a realm-local ordinary object or guest function under the
    /// current fuel allowance. Other object kinds return `None`. The
    /// lookup never calls guest code or follows prototypes.
    pub fn inspect_ordinary(
        &self,
        object: ObjectId,
        key: &[u16],
    ) -> Result<Option<OrdinaryProperty>, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        Ok(extension::inspect_ordinary(
            self.host,
            &mut state.budget,
            heap,
            &state.integers,
            object,
            key,
        )?)
    }

    /// Classify an intrinsic error object by its internal slot and direct
    /// prototype. Guest-controlled names and accessors are never read.
    pub fn error_kind(&self, value: Value) -> Result<Option<ErrorKind>, ExecutionError<H::Error>> {
        let Some(lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let Value::Object(id) = value else {
            return Ok(None);
        };
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        if !matches!(heap.kind(id)?, ObjectKind::Error) {
            return Ok(None);
        }
        let Some(proto) = heap.prototype(id)? else {
            return Ok(None);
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
                return Ok(Some(kind));
            }
        }
        Ok(None)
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
                pin!(bootstrap::initialize(self.host, budget)).await?
            });
        }
        heap.as_mut().ok_or(Fault::InvalidState)
    }

    /// Decode UTF-8 JSON data using the original realm intrinsic. Invalid
    /// UTF-8 and invalid JSON both produce guest syntax errors. The input is
    /// data, never JavaScript source or a call to an overridable property.
    pub async fn parse_json(&self, bytes: &[u8]) -> Result<Value, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.budget.check(host)?;
        if let Limit::Finite(limit) = state.budget.policy().limit(Resource::SourceBytes)
            && bytes.len() > limit
        {
            return Err(Fault::Exhausted(Resource::SourceBytes).into());
        }
        let mut frame = state.budget.reserve(host, Resource::Frames, 1)?;
        frame.charge(host, Resource::Fuel, bytes.len())?;
        let heap = pin!(self.heap(&mut frame, &mut state.heap)).await?;
        let step = if let Ok(text) = str::from_utf8(bytes) {
            pin!(heap.reserve(host, &mut frame, 1, text.len())).await?;
            let input = Value::String(heap.intern_str(host, &mut frame, text)?);
            lease.dirty = true;
            pin!(builtin::dispatch(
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
                let value = pin!(bootstrap::guest_error(host, &mut frame, heap, kind)).await?;
                lease.dirty = true;
                Err(ExecutionError::Exception(value))
            }
        };
        frame.check(host)?;
        lease.dirty = false;
        result
    }

    /// Run verified instructions without consuming or reparsing the program.
    /// Concurrent or recursive calls on this realm fail immediately.
    pub async fn execute<B>(&self, program: &Program<B>) -> Result<Value, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        program.admit(self.host, &mut state.budget)?;
        let root = program.borrowed().ok_or(Fault::Capacity)?;
        let entry = match root.options().goal {
            Goal::Eval => return Err(Fault::InvalidState.into()),
            Goal::Script => Entry::Script(&root),
            Goal::Module => {
                modules::standalone(self.host, &mut state.budget, &root)?;
                let code = pin!(modules::retain(
                    self.host,
                    &mut state.budget,
                    &mut state.programs,
                    &root
                ))
                .await?;
                lease.dirty = true;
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
        let result = pin!(self.drive(state, entry, &mut lease.dirty)).await;
        let value = state.finish(self.host, &mut lease.dirty, result)?;
        Ok(if matches!(entry, Entry::Module(_)) {
            Value::Undefined
        } else {
            value
        })
    }

    /// Link a fresh, explicitly authorized graph of source-text modules.
    /// Identities are local to this call. A later call creates new bindings
    /// and cannot replace modules captured by earlier evaluations.
    pub async fn execute_module<B, L>(
        &self,
        root: ModuleKey,
        programs: &[Program<B>],
        loader: &L,
    ) -> Result<Value, ModuleError<H::Error>>
    where
        B: AsRef<[u8]>,
        L: ModuleLoader<Error = H::Error>,
    {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy.into());
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        let linked = pin!(self.link_modules(state, root, programs, loader, &mut lease.dirty)).await;
        let mut modules = match linked {
            Ok(modules) => modules,
            Err(LinkError::Guest(kind)) => {
                state.budget.check(host)?;
                return Err(ModuleError::Link(kind));
            }
            Err(LinkError::Fault(error)) => return Err(error.into()),
        };
        let mut result = Ok(Value::Undefined);
        while let Some(instance) = modules.next_module(host, &mut state.budget)? {
            if let Err(error) =
                pin!(self.drive(state, Entry::Module(instance), &mut lease.dirty)).await
            {
                result = Err(error);
                break;
            }
        }
        modules.finish(&mut state.budget)?;
        Ok(state.finish(host, &mut lease.dirty, result)?)
    }

    async fn link_modules<B, L>(
        &self,
        state: &mut State<H>,
        root: ModuleKey,
        programs: &[Program<B>],
        loader: &L,
        dirty: &mut bool,
    ) -> Result<Evaluation<L::ModuleBuffer>, LinkError<H::Error>>
    where
        B: AsRef<[u8]>,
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
        *dirty = true;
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

    /// Invoke a function in this realm. All supplied handles must belong to
    /// this realm. The original program may already have been dropped.
    pub async fn call(
        &self,
        callee: ObjectId,
        receiver: Value,
        args: &[Value],
    ) -> Result<Value, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.budget.check(host)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        heap.kind(callee)?;
        extension::check_inputs(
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
        let result = pin!(self.drive(state, Entry::Call(call, args), &mut lease.dirty)).await;
        state.finish(host, &mut lease.dirty, result)
    }

    /// Poll the earliest atomic timeout once, using the executing host's
    /// UTC clock. Ties follow registration order. A due wait resolves to
    /// "timed-out" and its reactions enter the usual Promise job queue.
    pub async fn poll_timeout(&self) -> Result<Timeout, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.budget.check(host)?;
        let Some(heap) = state.heap.as_mut() else {
            return Ok(Timeout::Idle);
        };
        let promise = match pin!(atomics_wait::poll(host, &mut state.budget, heap)).await? {
            NextTimeout::Idle => return Ok(Timeout::Idle),
            NextTimeout::PendingAt(at) => return Ok(Timeout::PendingAt(at)),
            NextTimeout::Due(id) => id,
        };
        pin!(heap.reserve(host, &mut state.budget, 1, 9)).await?;
        lease.dirty = true;
        let message = heap.intern_str(host, &mut state.budget, "timed-out")?;
        let callee = atomics_wait::wake(host, &mut state.budget, heap, promise)?;
        let call = Invocation {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            destination: None,
        };
        let args = [Value::String(message)];
        let result = pin!(self.drive(state, Entry::Call(call, &args), &mut lease.dirty)).await?;
        if result != Value::Undefined {
            return Err(Fault::InvalidState.into());
        }
        state.finish(host, &mut lease.dirty, Ok(result))?;
        Ok(Timeout::Fired)
    }

    /// Run the oldest ready Promise job. Returns false for an empty queue.
    /// The embedder chooses when to advance this realm's job queue.
    pub async fn run_next_job(&self) -> Result<bool, ExecutionError<H::Error>> {
        let Some(mut lease) = Lease::new(&self.state) else {
            return Err(ExecutionError::Busy);
        };
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        state.budget.check(self.host)?;
        if state.jobs.ready() == 0 {
            return Ok(false);
        }
        let result = pin!(self.drive(state, Entry::Job, &mut lease.dirty)).await;
        state.finish(self.host, &mut lease.dirty, result)?;
        Ok(true)
    }

    async fn drive(
        &self,
        state: &mut State<H>,
        entry: Entry<'_>,
        dirty: &mut bool,
    ) -> Result<Value, ExecutionError<H::Error>> {
        let host = self.host;
        let root = if let Entry::Script(program) = entry {
            Some(program)
        } else {
            None
        };
        let memory = root.map_or(0, Program::byte_len);
        let mut code = state.budget.reserve(host, Resource::MemoryBytes, memory)?;
        let mut json = json_builtin::WorkScope::new(&mut code);
        let (budget, work) = json.split();
        let mut stores = Stores {
            heap: &mut state.heap,
            environments: &mut state.environments,
            programs: &mut state.programs,
            jobs: &mut state.jobs,
            integers: &mut state.integers,
            buffers: &mut state.buffers,
            collections: &mut state.collections,
            json: work,
        };
        let mut stack = Stack::new(budget);
        let mut staged = Pending::new();
        let mut flow = pin!(entry.start(host, &mut stack, &mut stores, dirty)).await?;
        loop {
            stack.budget().check(host)?;
            // One pending dispatch result avoids duplicating large temporaries
            // for each handler in an unoptimized native frame.
            let next = match flow {
                Flow::Run => pin!(self.guest(&mut stack, root, &mut stores, dirty)).await,
                Flow::Invoke(target, input) => {
                    let mut calls = stores.calls(host)?;
                    *dirty = true;
                    pin!(calls.start(&mut stack, target, CallArgs::from(&input))).await
                }
                Flow::Async(action) => {
                    *dirty = true;
                    let mut functions = vm_async::Functions {
                        host,
                        heap: stores.heap.as_mut().ok_or(Fault::InvalidState)?,
                        jobs: stores.jobs,
                        programs: stores.programs,
                        suspensions: &mut state.suspensions,
                    };
                    pin!(functions.run(&mut stack, action)).await
                }
                Flow::SuperCall(op) => {
                    *dirty = true;
                    let mut calls = stores.calls(host)?;
                    pin!(calls.derived(&mut stack, op)).await
                }
                Flow::Generator(action) => {
                    *dirty = true;
                    let mut generators = vm_generator::Generators {
                        host,
                        heap: stores.heap.as_mut().ok_or(Fault::InvalidState)?,
                        programs: stores.programs,
                        suspensions: &mut state.suspensions,
                    };
                    pin!(generators.run(&mut stack, action)).await
                }
                Flow::Dynamic(call) => {
                    let heap = stores.heap.as_mut().ok_or(Fault::InvalidState)?;
                    *dirty = true;
                    pin!(call.run(
                        host,
                        &mut stack,
                        heap,
                        stores.environments,
                        stores.programs,
                        &mut staged
                    ))
                    .await
                }
                Flow::Error(kind) => {
                    let budget = stack.budget();
                    let heap = pin!(self.heap(budget, stores.heap)).await?;
                    *dirty = true;
                    let value = pin!(bootstrap::guest_error(host, budget, heap, kind)).await?;
                    Ok(Flow::Complete(None, Err(value)))
                }
                Flow::Complete(dst, result) => {
                    if stack.is_empty() {
                        if !staged.is_empty() {
                            return Err(Fault::InvalidState.into());
                        }
                        if let Some(heap) = stores.heap.as_mut() {
                            heap.enter_realm(RealmId::PRIMARY)?;
                        }
                        return result.map_err(ExecutionError::Exception);
                    }
                    let mut view = stack.top()?;
                    if let Some(heap) = stores.heap.as_mut() {
                        view.context.activate(heap, stores.environments)?;
                    }
                    if matches!(view.context, Activation::Native(_)) {
                        let mut calls = stores.calls(host)?;
                        pin!(calls.resume(&mut stack, result)).await
                    } else if let Some(reason) =
                        stores.complete_guest(host, root, &mut view, dst, result)?
                    {
                        finish_guest(host, &mut stack, &mut stores, Err(reason))
                    } else {
                        Ok(Flow::Run)
                    }
                }
            };
            flow = next?;
        }
    }
    async fn guest(
        &self,
        stack: &mut Stack<'_, H, Activation>,
        root: Option<&Program<&[u8]>>,
        stores: &mut Stores<'_, H>,
        dirty: &mut bool,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let Stores {
            programs,
            heap,
            environments,
            integers,
            buffers,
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
            budget.charge(host, Resource::Fuel, 1)?;
            let program = current(root, programs, context)?;
            let instruction = program.instruction(context.pc).ok_or(Fault::InvalidState)?;
            if !tail_call::keeps_scope_private(&instruction) {
                environments.expose_call();
            }
            let action = Action::select(instruction, slots, arguments, &program, heap.as_ref())?;
            let step = match action {
                Action::Direct(step) => step.into(),
                Action::SuperCall(op) => return Ok(Flow::SuperCall(op)),
                Action::ImportMeta(dst) => {
                    let (Some(code), Some(heap)) = (context.code, heap.as_mut()) else {
                        return Err(Fault::InvalidState);
                    };
                    *dirty = true;
                    match pin!(modules::import_meta(host, budget, heap, programs, code)).await {
                        Ok(value) => Step::Write(dst, value),
                        Err(error) => return Err(error),
                    }
                }
                Action::Park => return Ok(Flow::Generator(Generator::Park)),
                Action::Await(value) => {
                    if context.async_body.is_none() && context.generator.is_none() {
                        // TODO(anp) Resume top-level module evaluation via its linking state.
                        return Err(Fault::Unsupported);
                    }
                    return Ok(Flow::Async(Async::Value(value)));
                }
                Action::Enter(scope) => {
                    pin!(scope.enter(host, budget, environments, context, &program)).await?;
                    *dirty = true;
                    Step::Next
                }
                Action::Leave => {
                    context.leave(environments)?;
                    Step::Next
                }
                Action::Heap(op) => {
                    let heap = pin!(self.heap(budget, heap)).await?;
                    *dirty = true;
                    // Closures and tagged template sites share the executing
                    // script's realm-local code identity.
                    if context.code.is_none()
                        && matches!(
                            instruction,
                            Instruction::Closure { .. }
                                | Instruction::NamedClosure { .. }
                                | Instruction::DerivedClosure { .. }
                                | Instruction::DefineMethod { .. }
                                | Instruction::Template { .. }
                        )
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
                    let code = vm_step::Code {
                        active: &program,
                        retained: programs,
                    };
                    match pin!(op.run(bindings, code, context, arguments, integers, buffers)).await
                    {
                        Ok(step) => step,
                        Err(error) => return Err(error),
                    }
                }
            };
            budget.check(host)?;
            return Ok(match step {
                Step::Next => {
                    context.advance()?;
                    continue;
                }
                Step::Jump(target) => {
                    context.pc = target;
                    continue;
                }
                Step::Write(dst, value) => {
                    write(slots, dst, value)?;
                    context.advance()?;
                    continue;
                }
                Step::SaveReference(dst, name, target) => {
                    reference_slot::write(slots, dst, name, target)?;
                    context.advance()?;
                    continue;
                }
                Step::Error(kind) => Flow::Error(kind),
                Step::Throw(reason) => Flow::Complete(None, Err(reason)),
                Step::Return(value) => return finish_guest(host, stack, stores, Ok(value)),
                Step::Call(target, args) => {
                    return Flow::call(host, stack, heap.as_ref(), instruction, target, args);
                }
                Step::Suspend(dst, step) => {
                    let realm = environments.realm(context.base)?;
                    return pin!(vm_call::suspend(host, stack, realm, dst, step)).await;
                }
            });
        }
    }
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Script(&'a Program<&'a [u8]>),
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
        dirty: &mut bool,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: Runtime,
    {
        let (cursor, registers) = match self {
            Self::Script(program) => (Cursor::script(), program.layout().registers),
            Self::Module(instance) => {
                let cursor = instance.cursor();
                let registers = current(None, stores.programs, &cursor)?.layout().registers;
                (cursor, registers)
            }
            Self::Call(target, args) => {
                let mut calls = stores.calls(host)?;
                *dirty = true;
                return pin!(calls.start(stack, target, CallArgs::Ready(Arguments::Values(args))))
                    .await;
            }
            Self::Job => {
                let mut calls = stores.calls(host)?;
                *dirty = true;
                return pin!(calls.job(stack)).await;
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
        Ok(Flow::Run)
    }
}

struct State<H: Runtime> {
    budget: Budget,
    heap: Option<Heap<H>>,
    environments: Environments<H>,
    programs: Programs<H>,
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
            environments: Environments::new(),
            programs: Programs::new(),
            jobs: Jobs::new(),
            suspensions: Suspensions::new(),
            integers: BigInts::new(),
            buffers: Buffers::new(),
            collections: Collections::new(),
        }
    }

    async fn restore<R>(
        &mut self,
        host: &H,
        policy: &Policy,
        checkpoint: &Checkpoint,
        reader: &mut R,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: PatternHost,
        R: Reader,
    {
        let (mut input, budget) = Decoder::new(host, reader, checkpoint, policy, SNAPSHOT_VERSION)?;
        self.budget = budget;
        // This flag requests host permission before the first allocation.
        // Reconcile it with the decoded tables before publishing anything.
        let secondary = input.flag()?;
        if secondary {
            Environments::authorize_secondary(host, &mut self.budget)?;
        }
        pin!(self.restore_heap(host, &mut input)).await?;
        if secondary != self.heap.as_ref().is_some_and(Heap::has_secondary) {
            return Err(SnapshotError::Invalid);
        }
        pin!(self.restore_links(host, &mut input)).await?;
        for &resource in Resource::ALL {
            if self.budget.used(resource) != checkpoint.budget().used(resource) {
                return Err(SnapshotError::Invalid);
            }
        }
        input.finish()?;
        if secondary {
            // Host storage and the reader's EOF check may revoke a grant.
            Environments::authorize_secondary(host, &mut self.budget)?;
        }
        Ok(())
    }

    /// Stage the heap and its backing stores in a separate polling frame.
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
        if input.flag()? {
            self.collections =
                pin!(Collections::read_snapshot(host, &mut self.budget, input)).await?;
            let mut heap = pin!(Heap::stage_snapshot(
                host,
                &mut self.budget,
                input,
                |kind| {
                    if buffer_snapshot::external(kind) {
                        return Ok(true);
                    }
                    if let ObjectKind::Function {
                        program, function, ..
                    } = kind
                    {
                        programs.function(CodeId(program), FunctionId(function))?;
                        Ok(true)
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
            let timers = buffer_snapshot::validate(input, &heap, &self.buffers)?;
            self.jobs = pin!(job_snapshot::read_snapshot(
                host,
                &mut self.budget,
                input,
                &mut heap,
                timers,
                valid_bigint,
                |input, heap, id| vm_forward::is_constructor_with(heap, &self.programs, id, || {
                    input.work(1)
                }),
            ))
            .await?;
            self.heap = Some(heap);
        } else if self.buffers.count() != 0 {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    /// Resolve forward references while the restored realm is still unpublished.
    async fn restore_links<R>(
        &mut self,
        host: &H,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: PatternHost,
        R: Reader,
    {
        let programs = &self.programs;
        let heap = self.heap.as_ref();
        modules::check_meta(input, programs, heap)?;
        let valid_value = |value| match value {
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => Ok(true),
            Value::Object(_) | Value::String(_) | Value::Symbol(_) => {
                heap.ok_or(Fault::InvalidState)?.check_value(value)?;
                Ok(true)
            }
            Value::BigInt(id) => Ok(self.integers.contains(id)),
        };
        self.environments = pin!(Environments::read_linked_snapshot(
            host,
            &mut self.budget,
            input,
            valid_value,
            |input, id| {
                let heap = heap.ok_or(SnapshotError::Invalid)?;
                vm_forward::is_constructor_with(heap, programs, id, || input.work(1))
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
                SnapshotLink::PrivateName(id) => {
                    let text = heap.ok_or(Fault::InvalidState)?.string(id)?;
                    Ok(text.len() > 1 && text.first() == Some(&u16::from(b'#')))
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
            arguments::check_snapshot(input, heap, &self.environments, programs)?;
            template::check_snapshot(input, heap, programs)?;
            let mut owners = activation_snapshot::Coverage::new(input.expected(Resource::Frames));
            for index in 0..heap.slot_count()? {
                input.work(1)?;
                if heap.has_secondary()
                    && let Some((realm, scope)) = heap.global_at(index)?
                {
                    let global = self
                        .environments
                        .environment(scope)
                        .map_err(SnapshotError::link)?;
                    if !self.environments.is_global(global)?
                        || self.environments.realm(global)? != realm
                    {
                        return Err(SnapshotError::Invalid);
                    }
                }
                if let Some(binding) = heap.private_at(index)? {
                    vm_private::check_binding(binding, heap, &self.environments, programs)
                        .map_err(SnapshotError::link)?;
                }
                let kind = heap.object_at(index)?;
                if let Some(kind) = kind {
                    owners = owners.claim(kind).ok_or(SnapshotError::Invalid)?;
                }
                if let Some(ObjectKind::RegExp { source, flags, .. }) = kind {
                    pin!(regexp_snapshot::check(
                        host,
                        &mut self.budget,
                        input,
                        heap.string(source)?,
                        heap.string(flags)?,
                    ))
                    .await?;
                }
                if let Some(ObjectKind::Proxy {
                    kind,
                    slots: Some(slots),
                }) = kind
                {
                    let constructor =
                        vm_forward::is_constructor_with(heap, programs, slots.target, || {
                            input.work(1)
                        })?;
                    if constructor != (kind == ProxyKind::Constructor) {
                        return Err(SnapshotError::Invalid);
                    }
                }
                // Two heap objects cannot share one collection brand.
                if let Some(ObjectKind::Collection(id)) = kind
                    && self.collections.snapshot_owner(id)?.index() != index
                {
                    return Err(SnapshotError::Invalid);
                }
                // A cursor can only capture an owner already present in
                // the heap, even at both endpoints of its traversal.
                if let Some(ObjectKind::CollectionIterator(cursor)) = kind
                    && self.collections.snapshot_iterator_owner(cursor)?.index() >= index
                {
                    return Err(SnapshotError::Invalid);
                }
                if let Some(ObjectKind::Function {
                    program,
                    function,
                    environment,
                    home,
                }) = kind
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
                    if self.environments.realm(scope)? != heap.realm_of(ObjectId::new(index))? {
                        return Err(SnapshotError::Invalid);
                    }
                }
            }
            if !owners.complete() {
                return Err(SnapshotError::Invalid);
            }
            heap.check_fields(input, |field, ordinal| {
                let code = programs.borrowed(CodeId(field.program))?;
                Ok(vm_function::valid_field(
                    &code,
                    FunctionId(field.class),
                    FunctionId(field.initializer),
                    ordinal,
                ))
            })?;
        }
        if input.expected(Resource::Frames) != 0 {
            let links = activation_snapshot::Links {
                jobs: &self.jobs,
                heap: heap.ok_or(SnapshotError::Invalid)?,
                programs,
                environments: &self.environments,
                integers: &self.integers,
            };
            self.suspensions = pin!(links.read(host, &mut self.budget, input)).await?;
        }
        Ok(())
    }

    fn finish(
        &mut self,
        host: &H,
        dirty: &mut bool,
        result: Result<Value, ExecutionError<H::Error>>,
    ) -> Result<Value, ExecutionError<H::Error>> {
        // Destruction of any temporary host-owned buffers may signal
        // cancellation. Check once more before exposing guest state.
        if matches!(result, Ok(_) | Err(ExecutionError::Exception(_))) {
            self.budget.check(host)?;
            *dirty = false;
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
    collections: &'a mut Collections<H>,
    json: &'a mut json_builtin::Work<H>,
}

impl<H: Runtime> Stores<'_, H> {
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
                let Some(handler) = Handler::find(host, view.budget, &program, bounds, context.pc)?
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

    fn calls<'a>(&'a mut self, host: &'a H) -> Result<Calls<'a, H>, Fault<H::Error>> {
        Ok(Calls {
            host,
            heap: self.heap.as_mut().ok_or(Fault::InvalidState)?,
            environments: self.environments,
            programs: self.programs,
            jobs: self.jobs,
            integers: self.integers,
            buffers: self.buffers,
            collections: self.collections,
            json: self.json,
        })
    }
}

struct Lease<'a, T, L: Lock<Option<T>>> {
    // Only normal guest completion or a guest throw may expose mutations.
    // Dropping a dirty execution releases the state and retires its realm.
    owned: Option<T>,
    dirty: bool,
    lock: &'a L,
}

impl<'a, T, L: Lock<Option<T>>> Lease<'a, T, L> {
    // Match the lease directly at each entry. Wrapping it in a Result
    // can duplicate the whole guest state on the native stack.
    fn new(lock: &'a L) -> Option<Self> {
        Some(Self {
            owned: lock.acquire()?,
            dirty: false,
            lock,
        })
    }
}

impl<T, L: Lock<Option<T>>> Drop for Lease<'_, T, L> {
    fn drop(&mut self) {
        if self.dirty {
            self.owned = None;
        }
        self.lock.release(self.owned.take());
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

#[derive(Debug)]
pub enum ExecutionError<E> {
    Busy,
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
            Self::Exception(_) => f.write_str("uncaught JavaScript exception"),
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for ExecutionError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy | Self::Exception(_) => None,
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
        Ok(value) => Ok(Flow::Complete(cursor.destination, Ok(value))),
        Err(kind) => {
            // [[Construct]] creates return errors after restoring the
            // caller, which can be a foreign builtin or a super call.
            let heap = stores.heap.as_mut().ok_or(Fault::InvalidState)?;
            stack.top()?.context.activate(heap, stores.environments)?;
            Ok(Flow::Error(kind))
        }
    }
}
