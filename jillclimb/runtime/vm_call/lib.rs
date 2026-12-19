//! Guest and native calls share an explicit, metered stack. Every guest
//! callback returns control to the dispatch loop, including during unwinding.
#![no_std]

use core::pin::pin;

use jillclimb_async_step::AsyncStep;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_builtin::{BuiltinHost, ClockHost, EntropyHost};
use jillclimb_bytecode::{CallKind, FunctionId, FunctionKind, Instruction, Program, Register};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, OwnQuery, Source, WorkStep};
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_compile_permission::StringCompilationHost;
use jillclimb_cursor::{Cursor, Origin};
use jillclimb_derived::{Derived, Fields};
use jillclimb_environment::{
    EnvironmentAccess, EnvironmentArena, EnvironmentId, Environments, ScopeBuffer, TailScopes,
};
use jillclimb_extension::{ExtensionHost, HostBuiltin, HostResult, HostResume, RealmSetup, Target};
use jillclimb_frames::{Arguments, Frame, FrameStack, JobFrame, Stack, StackHost};
use jillclimb_functions::{Closure, Construction, Invocation};
use jillclimb_heap::{ArgumentList, Heap, HeapHost, ObjectKind};
use jillclimb_import_permission::ImportHost;
use jillclimb_intrinsic::{
    ArrayMethod, AsyncFunctionMethod, AsyncIteratorMethod, Builtin, DisposableMethod,
    FunctionMethod, GeneratorMethod, Intrinsic, JsonMethod, PromiseMethod,
};
use jillclimb_jobs::{
    Callbacks, Function as PromiseFunction, Job, JobHost, Jobs, Reactions, Resumption,
};
use jillclimb_policy::{Budget, Fault, Host, Stop};
use jillclimb_programs::{CodeId, Pending, ProgramHost, Programs, ScriptOrModule};
use jillclimb_promise_objects::DisposalOutput;
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_shared_wait::Agent;
use jillclimb_value::{ObjectId, PropertyKey, RealmId, Value};
use jillclimb_vm_dynamic::{Caller, Constructor, DynamicCompiler, Eval, FunctionCall, Outcome};

// Each handler writes to the same slot. Borrow the successful step when
// advancing and move only a fault out of the slot. Applying `?` to the
// whole slot adds large temporaries to every poll in unoptimized builds.
macro_rules! invoke {
    ($output:ident, $family:expr, $handler:expr) => {
        pin!(jillclimb_call::wrap(pin!($handler), $family, &mut $output)).await
    };
}

/// An opaque storage slot holds either a guest cursor or a native continuation.
#[derive(Clone, Copy, Debug)]
pub enum Activation {
    Guest(Cursor),
    Native(Native),
}

impl Activation {
    pub fn source(&self) -> Option<ActiveSource> {
        match self {
            Self::Guest(cursor) => match cursor.origin {
                Origin::Defining => Some(
                    cursor
                        .code
                        .map_or(ActiveSource::Borrowed, ActiveSource::Code),
                ),
                Origin::Adapter { replaced } => replaced.map(ActiveSource::Code),
            },
            Self::Native(native) => match native.origin {
                NativeOrigin::Tail(Tail::Guest(id)) => Some(ActiveSource::Code(id)),
                NativeOrigin::Job(job) => {
                    Some(job.source().map_or(ActiveSource::Detached, |source| {
                        ActiveSource::Code(source.code())
                    }))
                }
                NativeOrigin::Tail(Tail::Native)
                | NativeOrigin::DirectJobCall
                | NativeOrigin::HostBuiltin
                | NativeOrigin::Forward => None,
            },
        }
    }

    /// The current snapshot format cannot represent native cleanup.
    pub const fn disposing(&self) -> bool {
        matches!(
            self,
            Self::Native(Native {
                resume: Some(Resume::Method(Method::DisposeAsync(_))),
                ..
            })
        )
    }

    /// The pending output of an awaited function or builtin. Async
    /// generator requests hold their capabilities in the request queue.
    pub const fn callbacks(&self) -> Option<Callbacks> {
        match self {
            Self::Guest(cursor) => {
                if let Some(body) = cursor.async_body {
                    return Some(body.callbacks);
                }
            }
            Self::Native(native) => {
                if let Some(Resume::Method(Method::ArrayAsync(state))) = &native.resume {
                    return Some(state.capability().callbacks);
                }
                if let Some(Resume::Method(Method::DisposeAsync(state))) = &native.resume {
                    return Some(state.callbacks());
                }
            }
        }
        None
    }

    /// Await and async completion use private intrinsics, not guest calls.
    /// The continuation and its immediate callee still consume metered
    /// storage. A getter or species callback sees the callee's own frame,
    /// not this continuation, so it must pass normal call admission.
    const fn invokes_async_intrinsic(&self, callee: &ObjectKind) -> bool {
        if matches!(callee, ObjectKind::Await { .. }) {
            return self.is_await_job();
        }
        let Self::Native(Native {
            target: None,
            resume: Some(Resume::Async(next)),
            ..
        }) = self
        else {
            return false;
        };
        match next {
            AfterAsync::Await(_) => matches!(
                callee,
                ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Resolve))
            ),
            AfterAsync::Return(_) | AfterAsync::More(_) => matches!(
                callee,
                ObjectKind::PromiseFunction(
                    PromiseFunction::Resolve(_) | PromiseFunction::Reject(_)
                )
            ),
            AfterAsync::Returned(_) => false,
        }
    }

    /// Only the job that selected the private handler can resume an
    /// already admitted frame. A user-supplied reaction is a new call.
    const fn is_await_job(&self) -> bool {
        matches!(
            self,
            Self::Native(Native {
                target: None,
                origin: NativeOrigin::Job(JobDispatch::Continuation(_)),
                resume: Some(Resume::Method(Method::Promise(next))),
                ..
            }) if next.is_internal_handler()
        )
    }

    /// Restore the caller before resuming a suspended or re-entered
    /// operation. A native continuation can have no callee of its own.
    pub fn activate<H>(
        &self,
        heap: &mut Heap<H>,
        env: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let realm = match self {
            Self::Guest(cursor) => env.realm(cursor.base)?,
            Self::Native(native) => native.realm,
        };
        heap.enter_realm(realm)
    }
}

impl JobFrame for Activation {
    type JobContext = AdmittedJob;

    fn job(AdmittedJob(plan): AdmittedJob) -> Self {
        Self::Native(Native {
            origin: NativeOrigin::Job(plan.dispatch),
            ..Native::new(plan.realm, None)
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Native {
    realm: RealmId,
    target: Option<Invocation>,
    destination: Option<Register>,
    resume: Option<Resume>,
    origin: NativeOrigin,
}

impl Native {
    const fn new(realm: RealmId, target: Option<Invocation>) -> Self {
        Self {
            realm,
            target,
            destination: None,
            resume: None,
            origin: NativeOrigin::Forward,
        }
    }

    /// A native caller retains its realm across a guest activation.
    pub const fn realm(&self) -> RealmId {
        self.realm
    }

    fn call<'a, E>(&self, args: &'a [Value]) -> Result<Call<'a>, Fault<E>> {
        if matches!(self.origin, NativeOrigin::HostBuiltin) {
            return Ok(Call {
                receiver: Value::Undefined,
                new_target: None,
                args,
            });
        }
        let target = self.target.ok_or(Fault::InvalidState)?;
        Ok(Call {
            receiver: target.receiver,
            new_target: target.new_target,
            args,
        })
    }

    /// Discard only continuations that have finished all observable work.
    /// Tail calls and direct job calls retain their slot through
    /// transparent forwarding by bound functions and proxies.
    const fn forwards(&self) -> bool {
        if let Some(Resume::Method(Method::Builtin(next))) = &self.resume {
            return next.forwards();
        }
        if !matches!(
            self.origin,
            NativeOrigin::Tail(_) | NativeOrigin::DirectJobCall
        ) {
            return false;
        }
        if let Some(Resume::Method(Method::ProxyCall(next))) = &self.resume {
            return next.forwards();
        }
        matches!(
            self.resume,
            Some(Resume::Forward(jillclimb_vm_forward::Resume::Forwarded))
        )
    }

    /// A parked Array factory has no parent register or new target.
    pub const fn parked_array(
        &self,
    ) -> Option<(ObjectId, Value, &jillclimb_array_from_async::Resume)> {
        if let Some(target) = self.target
            && target.destination.is_none()
            && target.new_target.is_none()
            && self.destination.is_none()
            && let Some(Resume::Method(Method::ArrayAsync(next))) = &self.resume
        {
            Some((target.callee, target.receiver, next))
        } else {
            None
        }
    }

    pub const fn awaiting_array(
        realm: RealmId,
        callee: ObjectId,
        receiver: Value,
        next: jillclimb_array_from_async::Resume,
    ) -> Self {
        let target = Invocation {
            callee,
            receiver,
            new_target: None,
            destination: None,
        };
        Self {
            resume: Some(Resume::Method(Method::ArrayAsync(next))),
            ..Self::new(realm, Some(target))
        }
    }

    /// Keep the request's promise below the generator until it yields
    /// control. A receiver with the wrong brand still gets this promise.
    pub fn generator_receiver<E>(&mut self, promise: ObjectId) -> Result<Value, Fault<E>> {
        let target = self.target.ok_or(Fault::InvalidState)?;
        if self.resume.is_some() || target.new_target.is_some() {
            return Err(Fault::InvalidState);
        }
        self.resume = Some(Resume::Async(AfterAsync::Return(Some(promise))));
        Ok(target.receiver)
    }

    /// A completed generator still awaits the argument of a return
    /// request. No guest instruction or lexical environment remains.
    pub const fn awaiting_return(realm: RealmId, owner: ObjectId) -> Self {
        Self {
            resume: Some(Resume::Async(AfterAsync::Returned(owner))),
            ..Self::new(realm, None)
        }
    }

    /// Only the completed generator's native return frame can drain
    /// requests without a callee or a consumer.
    pub const fn draining(&self) -> Option<ObjectId> {
        if let Some(Resume::Async(AfterAsync::Returned(owner))) = self.resume
            && self.target.is_none()
            && self.destination.is_none()
        {
            Some(owner)
        } else {
            None
        }
    }

    /// An internal await frame has no consumer register of its own.
    /// A native builtin that returns a promise may take its destination
    /// and expose the promise only at its first successful suspension.
    pub const fn park_output<E>(&mut self) -> Result<(Option<Register>, Value), Fault<E>> {
        if let Some(Resume::Method(method)) = self.resume.as_mut() {
            let Some(target) = self.target.as_mut() else {
                return Err(Fault::InvalidState);
            };
            let output = if let Method::ArrayAsync(state) = method {
                state.take_output()
            } else if let Method::DisposeAsync(state) = method {
                state.take_output()
            } else {
                return Err(Fault::InvalidState);
            };
            self.origin = NativeOrigin::Forward;
            return Ok((target.destination.take(), output));
        }
        if self.draining().is_none() {
            return Err(Fault::InvalidState);
        }
        Ok((None, Value::Undefined))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Host(HostResume),
    Async(AfterAsync),
    Checkpoint,
    Method(Method),
    Copy(jillclimb_copy_properties::Resume),
    Work {
        next: jillclimb_builtin_work::Resume,
        prepared: bool,
    },
    Forward(jillclimb_vm_forward::Resume),
    Prototype,
    Fields(Fields),
    Operand(jillclimb_operand::Resume),
    Property(jillclimb_view_reference::Resume),
    Name(jillclimb_vm_name::Resume),
    Dynamic(jillclimb_vm_dynamic::Resume),
}

impl Resume {
    /// Process another internal method on the same instruction frame.
    pub const fn enumerate(state: jillclimb_enumerate::Resume) -> Self {
        Self::Method(Method::Enumerate(state))
    }
}

impl From<Method> for Resume {
    fn from(method: Method) -> Self {
        Self::Method(method)
    }
}

impl From<jillclimb_module_import::Resume> for Resume {
    fn from(next: jillclimb_module_import::Resume) -> Self {
        Self::Method(Method::Import(next))
    }
}

/// Handlers that resume within a native call instead of forwarding control
/// to another activation. Polling them separately bounds dispatch stack use.
#[derive(Clone, Copy, Debug)]
pub enum Method {
    Import(jillclimb_module_import::Resume),
    Enumerate(jillclimb_enumerate::Resume),
    Temporal(jillclimb_temporal_builtin::Resume),
    Buffer(jillclimb_view_vm::Resume),
    ArrayAsync(jillclimb_array_from_async::Resume),
    DisposeAsync(jillclimb_async_dispose::Resume),
    IteratorDispose(jillclimb_async_iterator_dispose::Resume),
    Promise(jillclimb_promise_builtin::Resume),
    ProxyCall(jillclimb_proxy_call::Resume),
    AsyncIterator(jillclimb_async_iterator::Resume),
    Builtin(jillclimb_builtin::Resume),
    Json(jillclimb_json_builtin::Resume),
    Numeric(jillclimb_numeric_call::Resume),
    Collection(jillclimb_collection_builtin::Resume),
}

/// Borrow larger continuations in the shared dispatch frame. Only the
/// selected async handler needs an owned copy.
enum Awaiting<'a> {
    Array(Option<(&'a jillclimb_array_from_async::Resume, Result<Value, Value>)>),
    Dispose(Option<(&'a jillclimb_async_dispose::Resume, Result<Value, Value>)>),
    IteratorDispose(
        Option<(
            &'a jillclimb_async_iterator_dispose::Resume,
            Result<Value, Value>,
        )>,
    ),
}

/// Call operands from a guest window, a private list or native continuation.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    Registers { first: usize, count: usize },
    List(ArgumentList),
    Native(Source),
}

pub enum Generator {
    Park,
    Resume(Invocation, Resumption),
    Finish(Result<Value, Value>),
}

/// The methods that send a value into a generator. Constructors use
/// dynamic dispatch and never receive a resumption.
enum Resumer {
    Next,
    Return,
    Throw,
}

impl Resumer {
    const fn builtin(builtin: Builtin) -> Option<Self> {
        if let Builtin::Generator(method) = builtin {
            match method {
                GeneratorMethod::Next => Some(Self::Next),
                GeneratorMethod::Return => Some(Self::Return),
                GeneratorMethod::Throw => Some(Self::Throw),
                GeneratorMethod::Constructor => None,
            }
        } else if let Builtin::AsyncFunction(method) = builtin {
            match method {
                AsyncFunctionMethod::Next => Some(Self::Next),
                AsyncFunctionMethod::Return => Some(Self::Return),
                AsyncFunctionMethod::Throw => Some(Self::Throw),
                AsyncFunctionMethod::Constructor | AsyncFunctionMethod::GeneratorConstructor => {
                    None
                }
            }
        } else {
            None
        }
    }

    fn call<S, V, E>(
        self,
        stack: &mut FrameStack<'_, Activation, S, V, E>,
        target: Invocation,
        asynchronous: bool,
    ) -> Result<Flow, Fault<E>>
    where
        S: AsRef<[Frame<Activation>]> + AsMut<[Frame<Activation>]>,
        V: AsRef<[Value]> + AsMut<[Value]>,
    {
        let view = stack.top()?;
        let sent = view.arguments.first().copied().unwrap_or(Value::Undefined);
        let request = match self {
            Self::Next => Resumption::Next(sent),
            Self::Return => Resumption::Return(sent),
            Self::Throw => Resumption::Throw(sent),
        };
        if asynchronous {
            // Keep the native frame to deliver the request's promise.
            return Ok(Flow::Async(Async::Generator(Pull::Call(request))));
        }
        stack.pop()?;
        Ok(Flow::Generator(Generator::Resume(target, request)))
    }
}

pub enum Async {
    Generator(Pull),
    Start(Option<ObjectId>),
    Value(Value),
    Park(ObjectId),
    FinishDisposal {
        output: DisposalOutput,
        destination: Option<Register>,
        resolution: Result<ObjectId, Value>,
    },
    Resume(ObjectId, Value),
    Finish(Result<Value, Value>),
}

/// Steps of an async generator that may enter guest code through a
/// resolving function or a delayed return argument.
pub enum Pull {
    Call(Resumption),
    Yield(ObjectId, Value),
    Finish(ObjectId, Result<Value, Value>),
    More(ObjectId),
    Returned(ObjectId, Result<Value, Value>),
}

/// Delivery after intrinsic Promise resolution or completion of an async body.
#[derive(Clone, Copy, Debug)]
pub enum AfterAsync {
    Await(AwaitPoint),
    Return(Option<ObjectId>),
    More(ObjectId),
    Returned(ObjectId),
}

impl AfterAsync {
    pub const fn settle(
        self,
        callbacks: Callbacks,
        result: Result<Value, Value>,
    ) -> CallStep<Resume> {
        let (callee, value) = match result {
            Ok(value) => (callbacks.resolve, value),
            Err(reason) => (callbacks.reject, reason),
        };
        CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: jillclimb_call::Arguments::One(value),
            resume: Resume::Async(self),
        }
    }

    fn complete<S, V, E>(
        self,
        stack: &mut FrameStack<'_, Activation, S, V, E>,
        dst: Option<Register>,
        result: Result<Value, Value>,
    ) -> Result<Flow, Fault<E>>
    where
        S: AsRef<[Frame<Activation>]> + AsMut<[Frame<Activation>]>,
        V: AsRef<[Value]> + AsMut<[Value]>,
    {
        let flow = match self {
            Self::Await(point) => {
                let resolution = match result {
                    Ok(Value::Object(source)) => Ok(source),
                    Ok(_) => return Err(Fault::InvalidState),
                    Err(reason) => Err(reason),
                };
                match (point, resolution) {
                    (AwaitPoint::Park, Ok(source)) => Flow::Async(Async::Park(source)),
                    (AwaitPoint::Park, Err(reason)) => Flow::Complete(None, Err(reason)),
                    (AwaitPoint::Disposal(output), resolution) => {
                        // Keep this frame's source active until we attach the reaction.
                        return Ok(Flow::Async(Async::FinishDisposal {
                            output,
                            destination: dst,
                            resolution,
                        }));
                    }
                }
            }
            Self::Return(promise) => {
                result.map_err(|_| Fault::InvalidState)?;
                let value = promise.map_or(Value::Undefined, Value::Object);
                Flow::Complete(dst, Ok(value))
            }
            Self::More(owner) => {
                result.map_err(|_| Fault::InvalidState)?;
                Flow::Async(Async::Generator(Pull::More(owner)))
            }
            Self::Returned(owner) => Flow::Async(Async::Generator(Pull::Returned(owner, result))),
        };
        stack.pop()?;
        Ok(flow)
    }
}

/// What remains to run after the intrinsic Promise resolution.
#[derive(Clone, Copy, Debug)]
pub enum AwaitPoint {
    Park,
    Disposal(DisposalOutput),
}

impl AwaitPoint {
    pub fn resolve<H>(
        self,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(CallStep::Call {
            callee: heap.intrinsic(Intrinsic::PromiseResolve)?,
            receiver: Value::Object(heap.intrinsic(Intrinsic::Promise)?),
            args: jillclimb_call::Arguments::One(value),
            resume: Resume::Async(AfterAsync::Await(self)),
        })
    }
}

pub enum SuperCall {
    Constructor(Register),
    Invoke(Invocation, Input),
    Bind(ObjectId),
}

/// Inspect the FIFO head under the realm's exclusive lease. The host
/// may grant fuel before admission. No job can pass this one meanwhile.
struct JobPlan {
    realm: RealmId,
    dispatch: JobDispatch,
}

impl JobPlan {
    /// An import at the head belongs to the outer module scheduler.
    fn next<H>(jobs: &Jobs<H>) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: JobHost,
    {
        let queued = jobs.peek()?.ok_or(Fault::InvalidState)?;
        let context = queued.context;
        let dispatch = match queued.job {
            Job::Import(_) => return Ok(None),
            Job::Reaction {
                reactions: Reactions::Await { .. } | Reactions::Dispose(_),
                ..
            } => JobDispatch::Continuation(context.source),
            Job::Reaction {
                reactions: Reactions::Then { .. },
                ..
            }
            | Job::Thenable { .. }
            | Job::Imported { .. }
            | Job::ImportReaction(_) => JobDispatch::Call(context.source),
        };
        Ok(Some(Self {
            realm: context.realm,
            dispatch,
        }))
    }

    fn admit<H>(self, host: &H, stack: &Stack<'_, H, Activation>) -> Option<AdmittedJob>
    where
        H: StackHost<Activation>,
    {
        if matches!(self.dispatch, JobDispatch::Call(_)) && Entry::Push.exhausted(host, stack) {
            return None;
        }
        Some(AdmittedJob(self))
    }
}

/// Consumed to create one job frame. Its handler and result resolver
/// use the same reserved depth until that job leaves the stack.
pub struct AdmittedJob(JobPlan);

/// Native already holds the realm. A second copy here would change
/// the size and saved storage charge of every parked activation.
#[derive(Clone, Copy, Debug)]
enum JobDispatch {
    Continuation(Option<ScriptOrModule>),
    Call(Option<ScriptOrModule>),
}

impl JobDispatch {
    const fn source(self) -> Option<ScriptOrModule> {
        match self {
            Self::Continuation(source) | Self::Call(source) => source,
        }
    }
}

/// Actions that borrow the call machinery. Guest instructions and dynamic
/// compilation can run without its argument and dispatch temporaries.
pub enum CallAction {
    Checkpoint,
    Super(SuperCall),
    Invoke(Invocation, Input),
    InvokeBuiltin(HostBuiltin, Value),
    /// The native frame owns the arguments. Poll the handler after the
    /// invocation and frame setup futures have returned.
    Dispatch(ObjectKind),
}

pub enum Flow {
    Call(CallAction),
    Async(Async),
    Generator(Generator),
    Run,
    Dynamic(Dynamic),
    /// Deliver a guest completion to the current caller. Terminal faults
    /// never enter this path.
    Complete(Option<Register>, Result<Value, Value>),
    Error(GuestError),
}

impl Flow {
    pub const fn error(kind: ErrorKind) -> Self {
        Self::Error(GuestError::Kind(kind))
    }

    const fn completion(destination: Option<Register>, result: BuiltinStep) -> Self {
        match result {
            BuiltinStep::Return(value) => Self::Complete(destination, Ok(value)),
            BuiltinStep::Throw(value) => Self::Complete(None, Err(value)),
            BuiltinStep::Error(kind) => Self::error(kind),
        }
    }

    /// An identifier named eval is direct only when the resolved callee
    /// is the original intrinsic. Shadowed calls keep their normal receiver.
    pub fn call<H>(
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        heap: Option<&Heap<H>>,
        instruction: Instruction,
        target: Invocation,
        args: Input,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: StackHost<Activation, StackError = <H as Host>::Error> + HeapHost,
    {
        let strict = if let Instruction::CallEval { strict, .. } = instruction {
            strict
        } else if let Instruction::CallList {
            kind: kind @ (CallKind::Eval | CallKind::StrictEval),
            ..
        } = instruction
        {
            kind == CallKind::StrictEval
        } else {
            return Ok(Self::Call(CallAction::Invoke(target, args)));
        };
        let heap = heap.ok_or(Fault::InvalidState)?;
        if target.callee != heap.intrinsic(Intrinsic::Eval)? {
            return Ok(Self::Call(CallAction::Invoke(target, args)));
        }
        let view = stack.top()?;
        let Activation::Guest(caller) = view.context else {
            return Err(Fault::InvalidState);
        };
        // ArgumentListEvaluation finishes before eval examines its first
        // argument, including all iterator steps and later argument effects.
        let source = match args {
            Input::Registers { count: 0, .. } => Value::Undefined,
            Input::Registers { first, .. } => {
                *view.registers.get(first).ok_or(Fault::InvalidState)?
            }
            Input::List(list) => heap.first_argument(host, view.budget, list)?,
            Input::Native(_) => return Err(Fault::InvalidState),
        };
        let request = Eval::direct(source, target.destination, caller, strict);
        Ok(Self::Dynamic(Dynamic::Eval(request)))
    }
}

/// Select the diagnostic before polling its allocation. Ordinary guest
/// execution needs only one error branch on the native dispatch stack.
pub enum GuestError {
    Kind(ErrorKind),
    Type(&'static str),
    StackOverflow,
}

pub enum Dynamic {
    Eval(Eval),
    Function(FunctionCall),
    Realm(&'static RealmSetup),
}

impl Dynamic {
    fn builtin(builtin: Builtin, target: Invocation, argument: Value) -> Option<Self> {
        if builtin == Builtin::Function(FunctionMethod::Eval) {
            return Some(Self::Eval(Eval::indirect(argument, target.destination)));
        }
        let kind = if builtin == Builtin::Function(FunctionMethod::Constructor) {
            Constructor::Normal
        } else if builtin == Builtin::Generator(GeneratorMethod::Constructor) {
            Constructor::Generator
        } else if builtin == Builtin::AsyncFunction(AsyncFunctionMethod::Constructor) {
            Constructor::Async
        } else if builtin == Builtin::AsyncFunction(AsyncFunctionMethod::GeneratorConstructor) {
            Constructor::AsyncGenerator
        } else {
            return None;
        };
        let target = target.new_target.unwrap_or(target.callee);
        Some(Self::Function(FunctionCall::Start(kind, target)))
    }

    pub async fn run<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        heap: &mut Heap<H>,
        environments: &mut Environments<H>,
        code: DynamicCode<'_, H>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: StackHost<Activation, StackError = <H as Host>::Error>
            + DynamicCompiler
            + HeapHost
            + ProgramHost
            + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
            + SecondaryRealmHost,
    {
        let DynamicCode {
            root,
            programs,
            staged,
        } = code;
        let mut retained = None;
        // OrdinaryFunctionCreate and PerformEval inherit the active script
        // or module even across forwarding built-ins such as Reflect.apply.
        let caller = match ActiveSource::nearest(host, stack)? {
            ActiveSource::Detached => Caller::Detached,
            ActiveSource::Code(id) => Caller::Retained(id),
            ActiveSource::Borrowed => {
                Caller::Script(root.ok_or(Fault::InvalidState)?, &mut retained)
            }
        };
        match self {
            Self::Realm(setup) => {
                let value = pin!(jillclimb_guest_realm::create(
                    host,
                    stack.budget(),
                    heap,
                    environments,
                    setup
                ))
                .await?;
                complete(host, stack, BuiltinStep::Return(Value::Object(value)))
            }
            Self::Eval(request) => {
                // An indirect call can carry the replaced guest's source.
                // Direct eval still needs its caller's lexical environment.
                if matches!(stack.top()?.context, Activation::Native(_)) {
                    stack.pop()?;
                }
                let outcome =
                    pin!(request.begin(host, stack.budget(), heap, environments, programs, caller))
                        .await?;
                Self::save_root(host, stack, retained)?;
                pin!(Self::enter(host, stack, heap, outcome)).await
            }
            Self::Function(function) => {
                if matches!(function, FunctionCall::Start(..)) {
                    let count = stack.top()?.arguments.len();
                    pin!(stack.prepare(host, count)).await?;
                }
                let view = stack.top()?;
                let scope = environments.environment(heap.global_scope(heap.realm())?)?;
                let result =
                    pin!(function.advance(host, view, heap, programs, staged, (scope, caller)))
                        .await;
                match result {
                    Ok(ref step) => {
                        Self::save_root(host, stack, retained)?;
                        advance(host, stack, step, Resume::Dynamic)
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    /// Push only after compilation has returned, keeping its native stack
    /// separate from activation construction and stack growth.
    async fn enter<H>(
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        heap: &mut Heap<H>,
        outcome: Outcome,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: StackHost<Activation, StackError = <H as Host>::Error>
            + HeapHost
            + StringCompilationHost,
    {
        match outcome {
            Outcome::CompileError(rejection, original) => {
                // The typed cause and original handle survive compiler
                // cleanup. Create the error in the caller's realm.
                let step = pin!(jillclimb_vm_dynamic::reject(
                    host,
                    stack.budget(),
                    heap,
                    rejection,
                    Some(original)
                ))
                .await?;
                Ok(Flow::completion(None, step))
            }
            Outcome::Error(error) => Ok(Flow::error(error)),
            Outcome::Value(dst, value) => Ok(Flow::Complete(dst, Ok(value))),
            Outcome::Enter(cursor, registers) => {
                pin!(stack.push(
                    host,
                    Activation::Guest(cursor),
                    registers,
                    Arguments::Values(&[])
                ))
                .await?;
                jillclimb_compile_permission::authorize(host, stack.budget())
                    .map_err(Fault::widen)?;
                Ok(Flow::Run)
            }
        }
    }

    fn save_root<H>(
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        retained: Option<CodeId>,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        if let Some(id) = retained {
            let Some(Activation::Guest(cursor)) =
                stack.nearest(host, |frame| frame.source().is_some())?
            else {
                return Err(Fault::InvalidState);
            };
            if cursor.code.is_some() {
                return Err(Fault::InvalidState);
            }
            cursor.code = Some(id);
        }
        Ok(())
    }
}

/// Transparent forwarders supply no context. Detached code and a job with
/// no script both end the search, even on a reentrant interpreter stack.
#[derive(Clone, Copy)]
pub enum ActiveSource {
    Detached,
    Code(CodeId),
    Borrowed,
}

impl ActiveSource {
    fn nearest<H>(
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
    ) -> Result<Self, Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        Ok(stack
            .nearest(host, |frame| frame.source().is_some())?
            .and_then(|frame| frame.source())
            .unwrap_or(Self::Detached))
    }

    /// Resolve the issuing activation before a new job can run. A dormant
    /// reaction needs no source and a borrowed script is retained only once.
    pub async fn publish<H>(
        frame: Option<Self>,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        root: Option<&Program<&[u8]>>,
        programs: &mut Programs<H>,
        jobs: &mut Jobs<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: StackHost<Activation, StackError = <H as Host>::Error> + ProgramHost + JobHost,
    {
        let active = match frame {
            Some(active) => active,
            None => Self::nearest(host, stack)?,
        };
        let source = match active {
            Self::Detached => None,
            Self::Code(id) => programs.script_or_module(id)?,
            Self::Borrowed => {
                let root = root.ok_or(Fault::InvalidState)?;
                let id = pin!(programs.retain(host, stack.budget(), root)).await?;
                Dynamic::save_root(host, stack, Some(id))?;
                programs.script_or_module(id)?
            }
        };
        pin!(jobs.publish(host, stack.budget(), source)).await
    }
}

/// Code owned or borrowed by the current evaluation.
pub struct DynamicCode<'a, H: ProgramHost> {
    pub root: Option<&'a Program<&'a [u8]>>,
    pub programs: &'a mut Programs<H>,
    pub staged: &'a mut Pending<H>,
}

pub struct Calls<'a, H>
where
    H: BuiltinHost
        + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
        + ProgramHost
        + JobHost
        + BigIntHost
        + BufferHost
        + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub environments: &'a mut Environments<H>,
    pub programs: &'a Programs<H>,
    pub jobs: &'a mut Jobs<H>,
    pub integers: &'a mut BigInts<H>,
    pub buffers: &'a mut Buffers<H>,
    pub agent: Option<&'a Agent<'a>>,
    pub roots: &'a dyn jillclimb_host_roots::Retain<H::Error>,
    pub collections: &'a mut Collections<H>,
    pub json: &'a mut jillclimb_json_builtin::Work<H>,
}

impl<H> Calls<'_, H>
where
    H: BuiltinHost
        + ExtensionHost
        + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
        + ProgramHost
        + JobHost
        + StackHost<Activation, StackError = <H as Host>::Error>
        + BigIntHost
        + BufferHost
        + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    async fn extension(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        target: Target,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let response = pin!(jillclimb_extension::invoke(
            self.host,
            view.budget,
            self.heap,
            jillclimb_extension::HostStores {
                integers: self.integers,
                buffers: self.buffers,
                collections: self.collections,
                roots: Some(self.roots)
            },
            target,
            native.call(view.arguments)?
        ))
        .await?;
        pin!(self.host_result(stack, response)).await
    }

    /// Apply the checked response after releasing the host operation.
    async fn host_result(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        result: HostResult,
    ) -> Result<Flow, Fault<H::Error>> {
        let done = match result {
            HostResult::Return(value) => BuiltinStep::Return(value),
            HostResult::Throw(value) => BuiltinStep::Throw(value),
            HostResult::Call {
                callee,
                receiver,
                new_target,
                args,
                resume,
            } => {
                let step = CallStep::Forward {
                    callee,
                    receiver,
                    new_target,
                    args: args.into(),
                    resume,
                };
                return advance(self.host, stack, &step, Resume::Host);
            }
            HostResult::CallBuiltin {
                builtin,
                value,
                resume,
            } => {
                let Activation::Native(native) = stack.top()?.context else {
                    return Err(Fault::InvalidState);
                };
                native.resume = Some(Resume::Host(resume));
                return Ok(Flow::Call(CallAction::InvokeBuiltin(builtin, value)));
            }
            HostResult::CollectGarbage => {
                pin!(self.collections.collect(self.host, stack.budget())).await?;
                pin!(self.heap.collect(self.host, stack.budget())).await?;
                BuiltinStep::Return(Value::Undefined)
            }
            HostResult::RunPromiseJobs => return Ok(Flow::Call(CallAction::Checkpoint)),
            HostResult::Error(kind) => BuiltinStep::Error(kind),
            HostResult::CreateRealm(setup) => return Ok(Flow::Dynamic(Dynamic::Realm(setup))),
            HostResult::EvaluateScript(source) => {
                let Activation::Native(native) = stack.top()?.context else {
                    return Err(Fault::InvalidState);
                };
                let target = native.target.ok_or(Fault::InvalidState)?;
                let script = Eval::script(source, target.destination);
                return Ok(Flow::Dynamic(Dynamic::Eval(script)));
            }
            HostResult::BindShared(request) => {
                let view = stack.top()?;
                let object = request
                    .apply(
                        self.host,
                        view.budget,
                        self.heap,
                        self.buffers,
                        view.arguments,
                    )
                    .await?;
                BuiltinStep::Return(Value::Object(object))
            }
            // Resolved against the original argument list by extension::invoke.
            HostResult::AliasLocalShared { .. } | HostResult::FunctionIntrinsic { .. } => {
                return Err(Fault::InvalidState);
            }
            HostResult::DetachArrayBuffer { buffer, key } => {
                match self.views(stack.budget()).inputs().buffer(buffer) {
                    // Ordinary buffers have an empty [[ArrayBufferDetachKey]].
                    Ok(backing)
                        if key.is_none()
                            && !backing.shape.is_shared()
                            && !backing.shape.is_protected()
                            && !backing.shape.is_immutable() =>
                    {
                        self.buffers.detach(self.host, stack.budget(), backing.id)?;
                        BuiltinStep::Return(Value::Undefined)
                    }
                    Ok(_) => BuiltinStep::Error(ErrorKind::Type),
                    Err(error) => error.completion()?,
                }
            }
        };
        complete(self.host, stack, done)
    }

    const fn views<'s>(
        &'s mut self,
        budget: &'s mut Budget,
    ) -> jillclimb_view_access::Views<'s, H> {
        jillclimb_view_access::Views {
            host: self.host,
            budget,
            heap: self.heap,
            buffers: self.buffers,
            integers: self.integers,
        }
    }

    /// Enter the nested call after the host dispatch future has returned.
    pub async fn start_builtin(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        builtin: HostBuiltin,
        value: Value,
    ) -> Result<Flow, Fault<H::Error>> {
        let builtin = match builtin {
            HostBuiltin::JsonParse => Builtin::Json(JsonMethod::Parse),
            HostBuiltin::JsonStringify => Builtin::Json(JsonMethod::Stringify),
        };
        stack.budget().charge_fuel(self.host, 1).await?;
        self.environments.expose_call();
        if Entry::Push.exhausted(self.host, stack) {
            return Ok(Flow::Error(GuestError::StackOverflow));
        }
        let frame = Activation::Native(Native {
            origin: NativeOrigin::HostBuiltin,
            ..Native::new(self.heap.realm(), None)
        });
        pin!(stack.push(self.host, frame, 0, Arguments::Values(&[value]))).await?;
        Ok(Flow::Call(CallAction::Dispatch(ObjectKind::Builtin(
            builtin,
        ))))
    }

    pub async fn start(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        mut target: Invocation,
        args: CallArgs<'_>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        let host = self.host;
        stack.budget().charge_fuel(host, 1).await?;
        // Internal reactions enter here too. resume_await verifies the
        // Promise job caller before resuming a private handler.
        let kind = self
            .heap
            .object_at(target.callee.index())?
            .ok_or(Fault::InvalidState)?;
        if !matches!(kind, ObjectKind::Function { .. })
            || target.new_target.is_some()
            || matches!(args, CallArgs::Pending(_))
        {
            self.environments.expose_call();
        }
        if !kind.is_callable() {
            if matches!(kind, ObjectKind::Proxy { .. }) {
                let message = if target.new_target.is_some() {
                    "proxy is not a constructor"
                } else {
                    "proxy is not callable"
                };
                return Ok(Flow::Error(GuestError::Type(message)));
            }
            return Ok(Flow::error(ErrorKind::Type));
        }
        // Reflect.construct must reject either invalid target before even
        // reading the length of the argument list.
        if let Some(new) = target.new_target {
            let mut constructor = |id| {
                jillclimb_constructors::is_constructor(
                    host,
                    stack.budget(),
                    self.heap,
                    self.programs,
                    id,
                )
            };
            if !constructor(target.callee)? {
                return Ok(if matches!(kind, ObjectKind::Proxy { .. }) {
                    Flow::Error(GuestError::Type("proxy is not a constructor"))
                } else {
                    Flow::error(ErrorKind::Type)
                });
            }
            if new != target.callee && !constructor(new)? {
                return Ok(Flow::error(ErrorKind::Type));
            }
        }
        // A rejected call throws in its caller. Check admission before any
        // built-in (including a default constructor) enters the callee realm.
        let entry = self.entry(stack, &mut target)?;
        if entry.exhausted(host, stack)
            && (stack.is_empty() || !stack.top()?.context.invokes_async_intrinsic(&kind))
        {
            return Ok(Flow::Error(GuestError::StackOverflow));
        }
        let args = match args {
            CallArgs::Ready(args) => args,
            CallArgs::Own(query, values) => {
                let [Value::Object(object), key] = values else {
                    return Err(Fault::InvalidState);
                };
                let key = PropertyKey::from_value(key).ok_or(Fault::InvalidState)?;
                let expected =
                    Builtin::Reflect(jillclimb_intrinsic::ReflectMethod::GetOwnPropertyDescriptor);
                if kind != ObjectKind::Builtin(expected) {
                    return Err(Fault::InvalidState);
                }
                self.heap.enter_realm(self.heap.realm_of(target.callee)?)?;
                pin!(entry.enter_native(
                    host,
                    stack,
                    self.heap.realm(),
                    &target,
                    0,
                    Arguments::Values(&[])
                ))
                .await?;
                let step = pin!(jillclimb_view_vm::own_query(
                    &mut self.views(stack.budget()),
                    query,
                    object,
                    key,
                ))
                .await?;
                return advance(host, stack, &step, |next| {
                    Resume::Method(Method::Buffer(jillclimb_view_vm::Resume::Reflect(next)))
                });
            }
            CallArgs::Pending(args) => {
                return pin!(self.stage(stack, entry, target, args)).await;
            }
        };
        if let ObjectKind::Function {
            program, function, ..
        } = kind
        {
            let construction = if let Some(new) = target.new_target {
                let kind = self.function_kind(CodeId(program), FunctionId(function))?;
                if kind == FunctionKind::DerivedClass {
                    Some(Construction::Derived(new))
                } else {
                    // ClassDefinitionEvaluation creates a built-in for a missing
                    // constructor. Only that base constructor enters its realm
                    // before OrdinaryCreateFromConstructor reads newTarget.prototype.
                    if kind == FunctionKind::DefaultBase {
                        self.heap.enter_realm(self.heap.realm_of(target.callee)?)?;
                    }
                    let step = pin!(jillclimb_constructor_prototype::begin(
                        host,
                        stack.budget(),
                        self.heap,
                        new,
                        Intrinsic::ObjectPrototype,
                    ))
                    .await?;
                    match step {
                        jillclimb_constructor_prototype::Step::Ready(prototype) => {
                            Some(Construction::Base {
                                target: new,
                                prototype,
                            })
                        }
                        jillclimb_constructor_prototype::Step::Invoke(step) => {
                            let frame =
                                Activation::Native(Native::new(self.heap.realm(), Some(target)));
                            pin!(stack.push(host, frame, 0, args)).await?;
                            return advance(host, stack, &step, |()| Resume::Prototype);
                        }
                    }
                }
            } else {
                None
            };
            return pin!(self.guest(stack, entry, target, args, construction)).await;
        }
        pin!(self.native(stack, entry, kind, target, args)).await
    }

    // Keep the metadata lookup off the call dispatcher’s poll stack.
    fn function_kind(
        &self,
        code: CodeId,
        function: FunctionId,
    ) -> Result<FunctionKind, Fault<H::Error>> {
        Ok(self.programs.function(code, function)?.kind)
    }

    pub async fn derived(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        op: SuperCall,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        let derived = Derived::resolve(
            host,
            view.budget,
            self.heap,
            self.environments,
            self.programs,
            cursor.current,
        )?;
        match op {
            SuperCall::Constructor(dst) => Ok(Flow::Complete(
                Some(dst),
                Ok(derived.constructor(self.heap)?),
            )),
            SuperCall::Invoke(mut target, input) => {
                target.new_target = Some(derived.new_target());
                Ok(Flow::Call(CallAction::Invoke(target, input)))
            }
            SuperCall::Bind(object) => {
                let step =
                    pin!(derived.bind(host, view.budget, self.heap, self.environments, object))
                        .await?;
                match step {
                    CallStep::Complete(done) => Ok(Flow::completion(None, done)),
                    CallStep::Call { .. } | CallStep::Forward { .. } => {
                        pin!(suspend(
                            host,
                            stack,
                            self.heap.realm(),
                            None,
                            step.map_resume(Resume::Fields)
                        ))
                        .await
                    }
                }
            }
        }
    }

    fn resume_fields(
        &self,
        stack: &mut Stack<'_, H, Activation>,
        fields: Fields,
        result: Result<Value, Value>,
    ) -> Result<Flow, Fault<H::Error>> {
        let step = fields.resume(self.host, stack.budget(), self.heap, result)?;
        advance(self.host, stack, &step, Resume::Fields)
    }

    fn entry(
        &self,
        stack: &mut Stack<'_, H, Activation>,
        target: &mut Invocation,
    ) -> Result<Entry, Fault<H::Error>> {
        if stack.is_empty() || target.new_target.is_some() {
            return Ok(Entry::Push);
        }
        let view = stack.top()?;
        if matches!(
            view.context,
            Activation::Native(Native {
                origin: NativeOrigin::Job(JobDispatch::Call(_)),
                ..
            })
        ) {
            return Ok(Entry::DirectJobCall);
        }
        if let Activation::Native(native) = view.context
            && native.forwards()
            && let Some(caller) = native.target
            && caller.new_target.is_none()
            && target.destination.is_none()
        {
            target.destination = caller.destination;
            let tail = match native.origin {
                NativeOrigin::Tail(tail) => tail,
                NativeOrigin::Forward | NativeOrigin::HostBuiltin | NativeOrigin::DirectJobCall => {
                    Tail::Native
                }
                NativeOrigin::Job(_) => return Err(Fault::InvalidState),
            };
            return Ok(Entry::Replace(None, tail));
        }
        if let Activation::Guest(caller) = view.context
            && caller.function.is_some()
            && let Some(dst) = target.destination
        {
            let code = caller.code.ok_or(Fault::InvalidState)?;
            let program = self.programs.borrowed(code)?;
            if jillclimb_tail_call::returns_call(self.host, view.budget, &program, caller, dst)
                .map_err(jillclimb_policy::Stop::fault)?
            {
                target.destination = caller.destination;
                let previous = if caller.variable_scope == caller.base {
                    Some(TailScopes {
                        base: caller.base,
                        current: caller.current,
                        depth: caller.depth,
                    })
                } else {
                    None
                };
                let tail = match caller.origin {
                    Origin::Defining => Tail::Guest(code),
                    Origin::Adapter { replaced } => replaced.map_or(Tail::Native, Tail::Guest),
                };
                return Ok(Entry::Replace(previous, tail));
            }
        }
        Ok(Entry::Push)
    }

    /// Stage spread and reflection arguments only after the target checks.
    /// Ordinary calls never hold these working values on the native stack.
    async fn stage(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        entry: Entry,
        target: Invocation,
        args: PendingArgs,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let count = match args {
            PendingArgs::List(list) => self.heap.argument_count(list)?,
            PendingArgs::ArrayLike(_) => 0,
        };
        pin!(entry.enter_native(
            host,
            stack,
            self.heap.realm(),
            &target,
            count,
            Arguments::Values(&[])
        ))
        .await?;
        let step = match args {
            PendingArgs::List(list) => {
                let view = stack.top()?;
                self.heap
                    .copy_arguments(host, view.budget, list, view.registers)?;
                jillclimb_vm_forward::staged(target, count)
            }
            PendingArgs::ArrayLike(object) => {
                pin!(jillclimb_vm_forward::begin(
                    host, self.heap, stack, target, object
                ))
                .await?
            }
        };
        advance(host, stack, &step, Resume::Forward)
    }

    async fn guest(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        entry: Entry,
        target: Invocation,
        args: Arguments<'_>,
        new_target: Option<Construction>,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let ObjectKind::Function {
            program,
            function,
            environment,
            ..
        } = self.heap.kind(target.callee)?
        else {
            return Err(Fault::InvalidState);
        };
        let target = Invocation {
            callee: target.callee,
            receiver: target.receiver,
            new_target,
            destination: target.destination,
        };
        let code = CodeId(program);
        let function = FunctionId(function);
        let meta = self.programs.function(code, function)?;
        let environment = self.environments.environment(environment)?;
        let realm = self.heap.realm_of(target.callee)?;
        if self.environments.realm(environment)? != realm {
            return Err(Fault::InvalidState);
        }
        self.heap.enter_realm(realm)?;
        let closure = Closure {
            code,
            function,
            environment,
        };
        let Some(mut context) = pin!(closure.enter(
            host,
            stack.budget(),
            self.heap,
            self.environments,
            meta,
            target
        ))
        .await?
        else {
            return Ok(Flow::error(ErrorKind::Type));
        };
        let registers = usize::try_from(meta.registers).map_err(|_| Fault::Overflow)?;
        if self.programs.is_adapter(code)? {
            let replaced = if let Entry::Replace(_, Tail::Guest(id)) = entry {
                Some(id)
            } else {
                None
            };
            context.origin = Origin::Adapter { replaced };
        }
        let previous = match entry {
            Entry::Replace(base, _) => base,
            Entry::Push | Entry::DirectJobCall => None,
        };
        pin!(entry.enter(host, stack, Activation::Guest(context), registers, args)).await?;
        if jillclimb_tail_call::eligible(&meta) && new_target.is_none() {
            self.private_call(stack, previous)?;
        } else if meta.kind.is_async() || meta.kind.is_generator() {
            self.environments.retain_scopes();
        } else {
            self.environments.expose_call();
        }
        if meta.kind.is_async() && !meta.kind.is_generator() {
            return Ok(Flow::Async(Async::Start(None)));
        }
        Ok(Flow::Run)
    }

    /// The frame and arguments are live. Relocate only a freshly installed
    /// base with no saved scope references, before its first instruction.
    fn private_call(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        previous: Option<TailScopes>,
    ) -> Result<(), Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        let base = self.environments.enter_private_call(
            self.host,
            view.budget,
            cursor.base,
            previous,
            self.heap.slot_count()?,
        )?;
        cursor.base = base;
        cursor.current = base;
        cursor.variable_scope = base;
        Ok(())
    }

    async fn native(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        entry: Entry,
        kind: ObjectKind,
        target: Invocation,
        args: Arguments<'_>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        let host = self.host;
        // Proxies and bound functions forward calls without entering a
        // new execution context. Their eventual target chooses its realm.
        // Internal await handlers retain the verified job realm.
        if !matches!(
            kind,
            ObjectKind::BoundFunction { .. } | ObjectKind::Proxy { .. } | ObjectKind::Await { .. }
        ) {
            self.heap.enter_realm(self.heap.realm_of(target.callee)?)?;
        }
        pin!(entry.enter_native(host, stack, self.heap.realm(), &target, 0, args)).await?;
        if matches!(kind, ObjectKind::BoundFunction { .. }) {
            let step = pin!(jillclimb_vm_forward::bound(host, self.heap, stack, target)).await?;
            return advance(host, stack, &step, Resume::Forward);
        }
        if let ObjectKind::Builtin(builtin) = kind
            && let Some(method) =
                jillclimb_builtin_work::resolve_for(builtin, self.heap, target.receiver)?
        {
            return pin!(self.work(stack, Work::Begin(method), false)).await;
        }
        if let ObjectKind::Builtin(builtin) = kind
            && let Some(method) = Resumer::builtin(builtin)
        {
            return method.call(stack, target, matches!(builtin, Builtin::AsyncFunction(_)));
        }
        if let ObjectKind::Await { .. } = kind {
            return Self::resume_await(stack, target.callee);
        }
        if let ObjectKind::Builtin(Builtin::Array(ArrayMethod::FromAsync)) = kind {
            return pin!(self.async_method(stack, Awaiting::Array(None))).await;
        }
        if let ObjectKind::Builtin(Builtin::Disposable(DisposableMethod::DisposeAsync)) = kind {
            return pin!(self.async_method(stack, Awaiting::Dispose(None))).await;
        }
        if let ObjectKind::Builtin(Builtin::AsyncIterator(AsyncIteratorMethod::AsyncDispose)) = kind
        {
            return pin!(self.async_method(stack, Awaiting::IteratorDispose(None))).await;
        }
        // Proxy creation and revocation never invoke guest code.
        if matches!(kind, ObjectKind::ProxyRevoker(_)) {
            self.heap
                .revoke_proxy(host, stack.budget(), target.callee)?;
            return complete(host, stack, BuiltinStep::Return(Value::Undefined));
        }
        if let ObjectKind::Builtin(Builtin::Proxy(method)) = kind {
            let view = stack.top()?;
            let call = Call {
                receiver: target.receiver,
                new_target: target.new_target,
                args: view.arguments,
            };
            let done = pin!(jillclimb_proxy_builtin::create(
                host,
                view.budget,
                self.heap,
                self.programs,
                method,
                call
            ))
            .await?;
            return complete(host, stack, done);
        }
        Ok(Flow::Call(CallAction::Dispatch(kind)))
    }

    /// Accessors may be extracted and called with any receiver. Validate
    /// the function and its realm independently of the property lookup.
    async fn legacy_function(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: FunctionMethod,
        receiver: Value,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let invalid = BuiltinStep::Error(ErrorKind::Type);
        let Value::Object(object) = receiver else {
            return Ok(invalid);
        };
        let ObjectKind::Function {
            program, function, ..
        } = self.heap.kind(object)?
        else {
            return Ok(invalid);
        };
        let code = CodeId(program);
        let function = FunctionId(function);
        let meta = self.programs.function(code, function)?;
        let realm = self.heap.realm();
        if meta.kind != FunctionKind::Normal || meta.strict || self.heap.realm_of(object)? != realm
        {
            return Ok(invalid);
        }
        let host = self.host;
        let absent = BuiltinStep::Return(Value::Null);
        if method == FunctionMethod::Caller {
            let mut found = false;
            let caller = stack.nearest(host, |activation| {
                let Activation::Guest(cursor) = activation else {
                    return false;
                };
                if cursor.function.is_none() {
                    return false;
                }
                if found {
                    return true;
                }
                found = cursor.callee == Some(object);
                false
            })?;
            let Some(Activation::Guest(cursor)) = caller else {
                return Ok(absent);
            };
            let callee = cursor.callee.ok_or(Fault::InvalidState)?;
            let caller = self.programs.function(
                cursor.code.ok_or(Fault::InvalidState)?,
                cursor.function.ok_or(Fault::InvalidState)?,
            )?;
            // Never expose a strict, non-ordinary or foreign caller.
            if caller.strict
                || caller.kind != FunctionKind::Normal
                || self.heap.realm_of(callee)? != realm
            {
                return Ok(absent);
            }
            return Ok(BuiltinStep::Return(Value::Object(callee)));
        }
        let mut scope = None;
        let Some(args) = stack.arguments_of(host, |activation| {
            if let Activation::Guest(cursor) = activation
                && cursor.callee == Some(object)
                && cursor.function.is_some()
            {
                scope = Some(cursor.base);
                return true;
            }
            false
        })?
        else {
            return Ok(absent);
        };
        let mut bindings = jillclimb_lexical::Bindings {
            host,
            budget: args.budget,
            heap: self.heap,
            env: self.environments,
            scope: scope.ok_or(Fault::InvalidState)?,
        };
        let program = self.programs.borrowed(code)?;
        let copy = pin!(jillclimb_arguments::create(
            &mut bindings,
            &program,
            function,
            object,
            args.values,
            false,
        ))
        .await?;
        Ok(BuiltinStep::Return(Value::Object(copy)))
    }

    /// The native frame is ready. Isolate handler polling from frame
    /// preparation and forwarding to bound the native stack in debug builds.
    pub async fn dispatch(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        kind: ObjectKind,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let call = native.call(view.arguments)?;
        if let ObjectKind::Builtin(Builtin::Function(
            method @ (FunctionMethod::Caller | FunctionMethod::Arguments),
        )) = kind
        {
            let receiver = call.receiver;
            let step = pin!(self.legacy_function(stack, method, receiver)).await?;
            return complete(host, stack, step);
        }
        if let ObjectKind::Builtin(builtin) = kind
            && let Some(target) = native.target
            && let Some(dynamic) = Dynamic::builtin(builtin, target, call.arg(0))
        {
            return Ok(Flow::Dynamic(dynamic));
        }
        let mut output = Err(Fault::InvalidState);
        if let ObjectKind::Builtin(Builtin::Promise(method)) = kind {
            invoke!(
                output,
                Method::Promise,
                jillclimb_promise_builtin::call(
                    host,
                    view.budget,
                    self.heap,
                    self.jobs,
                    method,
                    call,
                    constructor_check(host, self.programs)
                )
            );
        } else if let Some(operation) = jillclimb_async_iterator::Operation::select(kind) {
            invoke!(
                output,
                Method::AsyncIterator,
                operation.invoke(host, view.budget, self.heap, call)
            );
        } else if let ObjectKind::PromiseFunction(function) = kind {
            invoke!(
                output,
                Method::Promise,
                jillclimb_promise_builtin::invoke(
                    host,
                    view.budget,
                    self.heap,
                    self.jobs,
                    function,
                    call,
                    constructor_check(host, self.programs)
                )
            );
        } else if let ObjectKind::Builtin(Builtin::Function(FunctionMethod::ToString)) = kind {
            let done = pin!(jillclimb_function_source::to_string(
                host,
                view.budget,
                self.heap,
                self.programs,
                call.receiver,
            ))
            .await?;
            return complete(host, stack, done);
        } else if let ObjectKind::Proxy { slots, .. } = kind {
            invoke!(
                output,
                Method::ProxyCall,
                jillclimb_proxy_call::begin(host, view.budget, self.heap, slots, call)
            );
        } else if matches!(
            kind,
            ObjectKind::HostFunction(_)
                | ObjectKind::KeyedHostFunction { .. }
                | ObjectKind::HostMethod { .. }
                | ObjectKind::HtmlDda(_)
        ) {
            let target = native.target.ok_or(Fault::InvalidState)?;
            return pin!(self.extension(stack, Target::Start(target.callee))).await;
        } else if let Some(method) = jillclimb_numeric_call::resolve(self.heap, kind)? {
            jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
            invoke!(
                output,
                Method::Numeric,
                jillclimb_numeric_call::begin(
                    host,
                    view.budget,
                    self.heap,
                    self.integers,
                    method,
                    call
                )
            );
        } else if let ObjectKind::Builtin(Builtin::Collection(method)) = kind {
            invoke!(
                output,
                Method::Collection,
                jillclimb_collection_builtin::begin(
                    host,
                    view.budget,
                    self.heap,
                    self.collections,
                    method,
                    call
                )
            );
        } else if let ObjectKind::Builtin(builtin) = kind
            && jillclimb_temporal_builtin::handles(builtin)
        {
            invoke!(
                output,
                Method::Temporal,
                jillclimb_temporal_builtin::begin(
                    host,
                    view.budget,
                    self.heap,
                    self.integers,
                    builtin,
                    call
                )
            );
        } else if let ObjectKind::Builtin(method) = kind
            && jillclimb_view_vm::handles(self.heap, method, call)?
        {
            invoke!(
                output,
                Method::Buffer,
                jillclimb_view_vm::begin(self.agent, &mut self.views(view.budget), method, call)
            );
        } else if let ObjectKind::Builtin(Builtin::Json(method)) = kind {
            jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
            let context = jillclimb_json_builtin::Context::new(host, self.integers.view()?);
            invoke!(
                output,
                Method::Json,
                jillclimb_json_builtin::begin(
                    context,
                    view.budget,
                    self.heap,
                    self.json,
                    method,
                    call
                )
            );
        } else if let ObjectKind::FormatFunction(formatter) = kind {
            invoke!(
                output,
                Method::Builtin,
                jillclimb_builtin::format(host, view.budget, self.heap, formatter, call)
            );
        } else if let ObjectKind::Builtin(builtin) = kind {
            invoke!(
                output,
                Method::Builtin,
                jillclimb_builtin::begin(host, view.budget, self.heap, builtin, call)
            );
        } else {
            return Err(Fault::Unsupported);
        }
        match output {
            Ok(ref step) => advance(host, stack, step, Into::into),
            Err(error) => Err(error),
        }
    }

    fn resume_await(
        stack: &mut Stack<'_, H, Activation>,
        handler: ObjectId,
    ) -> Result<Flow, Fault<H::Error>> {
        let sent = stack
            .top()?
            .arguments
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        let Activation::Native(native) = stack.pop()? else {
            return Err(Fault::InvalidState);
        };
        // Dropping an intervening tail caller cannot make its call a
        // direct invocation of an intrinsic reaction by a Promise job.
        if matches!(native.origin, NativeOrigin::Tail(_))
            || stack.is_empty()
            || !stack.top()?.context.is_await_job()
        {
            return Ok(Flow::error(ErrorKind::Type));
        }
        Ok(Flow::Async(Async::Resume(handler, sent)))
    }

    /// Mark the turn only after admission. Refusal leaves the realm usable.
    pub async fn start_job(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        mark: impl FnOnce() + Send,
    ) -> Result<Option<Flow>, Fault<H::Error>> {
        if !stack.is_empty() {
            return Err(Fault::InvalidState);
        }
        let plan = JobPlan::next(self.jobs)?.ok_or(Fault::MissingCapability(
            jillclimb_policy::Capability::ModuleLoader,
        ))?;
        let Some(admitted) = plan.admit(self.host, stack) else {
            return Ok(None);
        };
        mark();
        pin!(self.dispatch_job(stack, admitted)).await.map(Some)
    }

    /// The module scheduler must be ready for nested jobs. If the head
    /// job needs a loader or more stack, let the outer scheduler drain it later.
    pub async fn checkpoint(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        permit: Option<jillclimb_module_state::NestedJobs<'_>>,
    ) -> Result<Flow, Fault<H::Error>> {
        if permit.is_none() || self.jobs.ready() == 0 {
            return complete(self.host, stack, BuiltinStep::Return(Value::Undefined));
        }
        let Some(plan) = JobPlan::next(self.jobs)? else {
            return complete(self.host, stack, BuiltinStep::Return(Value::Undefined));
        };
        stack.budget().charge_fuel(self.host, 1).await?;
        let Some(admitted) = plan.admit(self.host, stack) else {
            return complete(self.host, stack, BuiltinStep::Return(Value::Undefined));
        };
        let Activation::Native(native) = stack.top()?.context else {
            return Err(Fault::InvalidState);
        };
        native.resume = Some(Resume::Checkpoint);
        pin!(self.dispatch_job(stack, admitted)).await
    }

    async fn dispatch_job(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        admitted: AdmittedJob,
    ) -> Result<Flow, Fault<H::Error>> {
        self.heap.enter_realm(admitted.0.realm)?;
        pin!(stack.push_job(self.host, admitted)).await?;
        let step = pin!(jillclimb_promise_builtin::next_job(
            self.host,
            stack.budget(),
            self.heap,
            self.jobs
        ))
        .await?
        .ok_or(Fault::InvalidState)?;
        advance(self.host, stack, &step, |next| {
            Resume::Method(Method::Promise(next))
        })
    }

    pub async fn resume(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        result: Result<Value, Value>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + ImportHost,
    {
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let host = self.host;
        let mut output = Err(Fault::InvalidState);
        match native.resume.take().ok_or(Fault::InvalidState)? {
            Resume::Host(resume) => {
                let target = native.target.ok_or(Fault::InvalidState)?;
                return pin!(self.extension(stack, Target::Resume(target.callee, resume, result)))
                    .await;
            }
            Resume::Checkpoint => {
                return match result {
                    Err(reason) => complete(host, stack, BuiltinStep::Throw(reason)),
                    Ok(_) => Ok(Flow::Call(CallAction::Checkpoint)),
                };
            }
            Resume::Async(next) => {
                let dst = native
                    .target
                    .map_or(native.destination, |target| target.destination);
                return next.complete(stack, dst, result);
            }
            Resume::Work { next, prepared } => {
                return pin!(self.work(stack, Work::Resume(next, result), prepared)).await;
            }
            Resume::Dynamic(next) => {
                let function = FunctionCall::Resume(next, result);
                return Ok(Flow::Dynamic(Dynamic::Function(function)));
            }
            Resume::Method(next) => {
                return pin!(self.resume_method(stack, next, result)).await;
            }
            Resume::Fields(next) => return self.resume_fields(stack, next, result),
            Resume::Prototype => match result {
                Err(reason) => return complete(host, stack, BuiltinStep::Throw(reason)),
                Ok(value) => {
                    let mut target = native.target.ok_or(Fault::InvalidState)?;
                    let new = target.new_target.ok_or(Fault::InvalidState)?;
                    let Some(prototype) = jillclimb_constructor_prototype::finish(
                        host,
                        view.budget,
                        self.heap,
                        new,
                        value,
                        Intrinsic::ObjectPrototype,
                    )?
                    else {
                        return complete(host, stack, BuiltinStep::Error(ErrorKind::Type));
                    };
                    let construction = Construction::Base {
                        target: new,
                        prototype,
                    };
                    // The forwarding frame retains the original destination,
                    // so the constructor needs another frame after the getter.
                    native.resume = Some(Resume::Forward(jillclimb_vm_forward::Resume::Forwarded));
                    target.destination = None;
                    if Entry::Push.exhausted(host, stack) {
                        return Ok(Flow::Error(GuestError::StackOverflow));
                    }
                    return pin!(self.guest(
                        stack,
                        Entry::Push,
                        target,
                        Arguments::Forward { skip: 0 },
                        Some(construction)
                    ))
                    .await;
                }
            },
            Resume::Forward(next) => {
                let target = native.target.ok_or(Fault::InvalidState)?;
                invoke!(
                    output,
                    Resume::Forward,
                    jillclimb_vm_forward::resume(host, self.heap, stack, target, next, result)
                );
            }
            Resume::Copy(next) => invoke!(
                output,
                Resume::Copy,
                jillclimb_copy_properties::resume(host, view.budget, self.heap, next, result)
            ),
            Resume::Property(next) => invoke!(
                output,
                Resume::Property,
                jillclimb_view_reference::resume(&mut self.views(view.budget), next, result)
            ),
            Resume::Name(next) => return pin!(self.resume_name(stack, next, result)).await,
            Resume::Operand(next) => invoke!(
                output,
                Resume::Operand,
                jillclimb_operand::resume(
                    host,
                    view.budget,
                    self.heap,
                    self.integers,
                    next,
                    result
                )
            ),
        }
        match output {
            Ok(ref step) => advance(host, stack, step, Into::into),
            Err(error) => Err(error),
        }
    }

    async fn async_method(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: Awaiting<'_>,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let call = native.call(view.arguments)?;
        if matches!(
            method,
            Awaiting::Array(None) | Awaiting::Dispose(None) | Awaiting::IteratorDispose(None)
        ) {
            jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
        }
        // As in the synchronous dispatch, share one result slot. Widen
        // a continuation only after the nested poll has returned.
        let mut output = Err(Fault::InvalidState);
        match method {
            Awaiting::Array(next) => {
                let check = constructor_check(host, self.programs);
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_array_from_async::invoke(
                        host,
                        view.budget,
                        self.heap,
                        call,
                        check,
                        next.map(|(state, value)| (*state, value))
                    )),
                    |step| step.map_resume(Method::ArrayAsync),
                    &mut output
                ))
                .await;
            }
            Awaiting::IteratorDispose(next) => {
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_async_iterator_dispose::invoke(
                        host,
                        view.budget,
                        self.heap,
                        call.receiver,
                        next
                    )),
                    |step| step.map_resume(Method::IteratorDispose),
                    &mut output
                ))
                .await;
            }
            Awaiting::Dispose(next) => {
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_async_dispose::invoke(
                        host,
                        view.budget,
                        self.heap,
                        call,
                        next.map(|(state, value)| (*state, value))
                    )),
                    |step| step.map_resume(Method::DisposeAsync),
                    &mut output
                ))
                .await;
            }
        }
        let step = match output {
            Ok(AsyncStep::Run(ref step)) => return advance(host, stack, step, Resume::Method),
            Ok(AsyncStep::Settle(owner, result)) => {
                let capability = owner.capability();
                capability.check_intrinsic(self.heap)?;
                AfterAsync::Return(owner.output()).settle(capability.callbacks, result)
            }
            Ok(AsyncStep::AwaitDisposal(value, output)) => {
                AwaitPoint::Disposal(output).resolve(self.heap, value)?
            }
            Ok(AsyncStep::Await(value, resume)) => {
                native.resume = Some(Resume::Method(resume));
                return Ok(Flow::Async(Async::Value(value)));
            }
            Err(error) => return Err(error),
        };
        // No more native work can resume. Reuse its metered frame so
        // Promise resolution has the same call budget as a direct call.
        let target = native.target.take().ok_or(Fault::InvalidState)?;
        native.destination = target.destination;
        advance(host, stack, &step, Into::into)
    }

    async fn resume_name(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        next: jillclimb_vm_name::Resume,
        result: Result<Value, Value>,
    ) -> Result<Flow, Fault<H::Error>> {
        let step = pin!(next.run(
            self.host,
            stack.budget(),
            self.heap,
            self.environments,
            result
        ))
        .await?;
        match step {
            jillclimb_vm_name::Step::Access(step) => advance(self.host, stack, &step, Resume::Name),
            jillclimb_vm_name::Step::Save(cursor, reference) => {
                // ResolveName produces a pair of private slots in the
                // suspended guest instruction instead of a guest value.
                stack.budget().check(self.host)?;
                let Activation::Native(_) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let view = stack.top()?;
                let Activation::Guest(_) = view.context else {
                    return Err(Fault::InvalidState);
                };
                let target = reference.target().map(EnvironmentId::index);
                jillclimb_reference_slot::write(view.registers, cursor, reference.name(), target)?;
                Ok(Flow::Complete(None, Ok(Value::Undefined)))
            }
        }
    }

    async fn resume_method(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: Method,
        result: Result<Value, Value>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + ImportHost,
    {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let mut output = Err(Fault::InvalidState);
        match method {
            Method::Enumerate(next) => invoke!(
                output,
                Method::Enumerate,
                jillclimb_enumerate::resume(host, view.budget, self.heap, next, result)
            ),
            Method::Import(next) => invoke!(
                output,
                Method::Import,
                jillclimb_module_import::resume(
                    host,
                    view.budget,
                    self.heap,
                    self.integers,
                    self.jobs,
                    next,
                    result
                )
            ),
            Method::Buffer(next) => invoke!(
                output,
                Method::Buffer,
                jillclimb_view_vm::resume(
                    self.agent,
                    &mut self.views(view.budget),
                    next,
                    native.call(view.arguments)?,
                    result
                )
            ),
            Method::ArrayAsync(ref next) => {
                return pin!(self.async_method(stack, Awaiting::Array(Some((next, result))))).await;
            }
            Method::IteratorDispose(ref next) => {
                return pin!(
                    self.async_method(stack, Awaiting::IteratorDispose(Some((next, result))))
                )
                .await;
            }
            Method::DisposeAsync(ref next) => {
                return pin!(self.async_method(stack, Awaiting::Dispose(Some((next, result)))))
                    .await;
            }
            Method::Builtin(next) => {
                let call = native.call(view.arguments)?;
                invoke!(
                    output,
                    Method::Builtin,
                    jillclimb_builtin::resume(host, view.budget, self.heap, next, call, result)
                );
            }
            Method::Json(next) => {
                let call = native.call(view.arguments)?;
                jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
                let (Ok(value) | Err(value)) = result;
                self.heap.check_value(value)?;
                let context = jillclimb_json_builtin::Context::new(host, self.integers.view()?);
                invoke!(
                    output,
                    Method::Json,
                    jillclimb_json_builtin::resume(
                        context,
                        view.budget,
                        self.heap,
                        self.json,
                        next,
                        call,
                        result
                    )
                );
            }
            Method::AsyncIterator(next) => invoke!(
                output,
                Method::AsyncIterator,
                next.resume(host, view.budget, self.heap, self.jobs, result)
            ),
            Method::Promise(next) => invoke!(
                output,
                Method::Promise,
                jillclimb_promise_builtin::resume(
                    host,
                    view.budget,
                    self.heap,
                    self.jobs,
                    next,
                    result,
                    constructor_check(host, self.programs)
                )
            ),
            Method::Numeric(next) => {
                let call = native.call(view.arguments)?;
                invoke!(
                    output,
                    Method::Numeric,
                    jillclimb_numeric_call::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.integers,
                        next,
                        call,
                        result
                    )
                );
            }
            Method::Collection(next) => {
                let call = native.call(view.arguments)?;
                invoke!(
                    output,
                    Method::Collection,
                    jillclimb_collection_builtin::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.collections,
                        next,
                        call,
                        result
                    )
                );
            }
            Method::Temporal(next) => {
                let call = native.call(view.arguments)?;
                invoke!(
                    output,
                    Method::Temporal,
                    jillclimb_temporal_builtin::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.integers,
                        next,
                        call,
                        result
                    )
                );
            }
            Method::ProxyCall(next) => {
                let call = native.call(view.arguments)?;
                invoke!(
                    output,
                    Method::ProxyCall,
                    jillclimb_proxy_call::resume(host, view.budget, self.heap, next, call, result)
                );
            }
        }
        match output {
            Ok(ref step) => advance(host, stack, step, Into::into),
            Err(error) => Err(error),
        }
    }

    /// Only native frames may grow. A guest callback returns through
    /// normal dispatch with the same arguments and scratch window.
    async fn work(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        mut work: Work,
        mut prepared: bool,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        loop {
            let view = stack.top()?;
            let Activation::Native(native) = view.context else {
                return Err(Fault::InvalidState);
            };
            let call = native.call(view.arguments)?;
            view.budget.charge_fuel(host, 1).await?;
            let context = jillclimb_builtin_work::Context {
                host,
                integers: self.integers,
                buffers: self.buffers,
                programs: self.programs,
            };
            let step = match work {
                Work::Begin(method) => {
                    jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
                    pin!(jillclimb_builtin_work::begin(
                        context,
                        view.budget,
                        self.heap,
                        method,
                        call
                    ))
                    .await?
                }
                Work::Resume(next, result) => {
                    let (Ok(value) | Err(value)) = result;
                    self.heap.check_value(value)?;
                    pin!(jillclimb_builtin_work::resume(
                        context,
                        view.budget,
                        self.heap,
                        call,
                        view.registers,
                        next,
                        result
                    ))
                    .await?
                }
            };
            match step {
                WorkStep::Run(step) => {
                    return advance(host, stack, &step, |next| Resume::Work { next, prepared });
                }
                WorkStep::Prepare { slots, resume } => {
                    if prepared {
                        pin!(stack.grow(host, slots)).await?;
                    } else {
                        pin!(stack.prepare(host, slots)).await?;
                        prepared = true;
                    }
                    work = Work::Resume(resume, Ok(Value::Undefined));
                }
            }
        }
    }
}

enum Work {
    Begin(jillclimb_builtin_work::Method),
    Resume(jillclimb_builtin_work::Resume, Result<Value, Value>),
}

/// Native forwarding must preserve the defining `ScriptOrModule` of a
/// replaced caller, including code deliberately detached from any source.
#[derive(Clone, Copy, Debug)]
enum Tail {
    Native,
    Guest(CodeId),
}

#[derive(Clone, Copy, Debug)]
enum NativeOrigin {
    Forward,
    /// A host-selected built-in has no guest function object or receiver.
    HostBuiltin,
    DirectJobCall,
    Tail(Tail),
    Job(JobDispatch),
}

enum Entry {
    Push,
    /// Only calls directly from the admitted job frame use its slot.
    DirectJobCall,
    Replace(Option<TailScopes>, Tail),
}

impl Entry {
    /// Replacements keep their depth. A direct job call pushes a metered
    /// frame at the depth admitted before dequeue, even if the limit fell.
    fn exhausted<H>(&self, host: &H, stack: &Stack<'_, H, Activation>) -> bool
    where
        H: StackHost<Activation>,
    {
        match self {
            Self::Push => host
                .call_limit()
                .is_some_and(|limit| stack.at_call_limit(limit)),
            Self::DirectJobCall | Self::Replace(..) => false,
        }
    }

    // Frame admission can suspend. Borrow only the target and stack, so
    // unrelated scratch buffers never need to be shared between threads.
    async fn enter_native<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        realm: RealmId,
        target: &Invocation,
        registers: usize,
        args: Arguments<'_>,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        let frame = Activation::Native(Native {
            origin: match self {
                Self::Push => NativeOrigin::Forward,
                Self::DirectJobCall => NativeOrigin::DirectJobCall,
                Self::Replace(_, tail) => NativeOrigin::Tail(tail),
            },
            ..Native::new(realm, Some(*target))
        });
        pin!(self.enter(host, stack, frame, registers, args)).await
    }

    async fn enter<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        frame: Activation,
        registers: usize,
        args: Arguments<'_>,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        match self {
            Self::Push | Self::DirectJobCall => {
                pin!(stack.push(host, frame, registers, args)).await
            }
            Self::Replace(..) => pin!(stack.replace(host, frame, registers, args)).await,
        }
    }
}

pub enum CallArgs<'a> {
    Ready(Arguments<'a>),
    Own(OwnQuery, [Value; 2]),
    Pending(PendingArgs),
}

impl<'a> From<&'a Input> for CallArgs<'a> {
    fn from(input: &'a Input) -> Self {
        let args = match input {
            Input::List(list) => return Self::Pending(PendingArgs::List(*list)),
            Input::Registers { first, count }
            | Input::Native(Source::Registers { first, count }) => Arguments::Registers {
                first: *first,
                count: *count,
            },
            Input::Native(Source::Values(jillclimb_call::Arguments::Own(query, values))) => {
                return Self::Own(*query, *values);
            }
            Input::Native(Source::Values(args)) => Arguments::Values(args.as_ref()),
            Input::Native(Source::Skip(skip)) => Arguments::Forward { skip: *skip },
            Input::Native(Source::ArrayLike(object)) => {
                return Self::Pending(PendingArgs::ArrayLike(*object));
            }
        };
        Self::Ready(args)
    }
}

/// Arguments requiring a forwarding frame. A private list is already
/// evaluated. Array-like inputs can still call getters.
pub enum PendingArgs {
    List(ArgumentList),
    ArrayLike(ObjectId),
}

/// An instruction has no callee of its own. Preserve its destination
/// until all guest callbacks finish, or a throw unwinds this frame.
pub async fn suspend<H>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    realm: RealmId,
    destination: Option<Register>,
    step: CallStep<Resume>,
) -> Result<Flow, Fault<H::StackError>>
where
    H: StackHost<Activation>,
{
    let native = Native {
        destination,
        ..Native::new(realm, None)
    };
    pin!(stack.push(host, Activation::Native(native), 0, Arguments::Values(&[]))).await?;
    advance(host, stack, &step, Into::into)
}

/// Save a continuation in its metered frame before returning control to
/// the VM. Dispatch results never carry a copy of the continuation.
fn advance<H, R>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    step: &CallStep<R>,
    convert: impl FnOnce(R) -> Resume,
) -> Result<Flow, Fault<H::StackError>>
where
    H: StackHost<Activation>,
    R: Copy,
{
    let (target, input, resume) = match *step {
        CallStep::Complete(done) => return complete(host, stack, done),
        CallStep::Call {
            callee,
            receiver,
            args,
            ref resume,
        } => (
            Invocation {
                callee,
                receiver,
                new_target: None,
                destination: None,
            },
            Source::Values(args),
            resume,
        ),
        CallStep::Forward {
            callee,
            receiver,
            new_target,
            args,
            ref resume,
        } => (
            Invocation {
                callee,
                receiver,
                new_target,
                destination: None,
            },
            args,
            resume,
        ),
    };
    stack.budget().poll(host).map_err(Stop::fault)?;
    let Activation::Native(native) = stack.top()?.context else {
        return Err(Fault::InvalidState);
    };
    // Convert only the callback stored on the frame. A complete method
    // can pop without materializing a second, larger call step.
    native.resume = Some(convert(*resume));
    Ok(Flow::Call(CallAction::Invoke(target, Input::Native(input))))
}

/// A completed handler has no guest continuation. Consume its result
/// directly to avoid materializing the full callback state at each return.
fn complete<H>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    done: BuiltinStep,
) -> Result<Flow, Fault<H::StackError>>
where
    H: StackHost<Activation>,
{
    stack.budget().poll(host).map_err(Stop::fault)?;
    let Activation::Native(native) = stack.pop()? else {
        return Err(Fault::InvalidState);
    };
    let destination = native
        .target
        .map_or(native.destination, |target| target.destination);
    Ok(Flow::completion(destination, done))
}

/// The VM already holds these two references. Capturing them directly
/// avoids storing a temporary constructor view across suspension.
fn constructor_check<H>(
    host: &H,
    programs: &Programs<H>,
) -> impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    move |budget, heap, id| jillclimb_constructors::is_constructor(host, budget, heap, programs, id)
}
