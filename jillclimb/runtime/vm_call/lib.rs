//! Guest and native calls share an explicit, metered stack. Every guest
//! callback returns control to the dispatch loop, including during unwinding.
#![no_std]

use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_async_step::AsyncStep;
use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_builtin::{BuiltinHost, ClockHost, EntropyHost};
use jillclimb_builtin_work::{Parked as ParkedWork, Reply as WorkReply, Step as WorkStep};
use jillclimb_bytecode::{CallKind, FunctionId, FunctionKind, Instruction, Program, Register};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, OwnQuery, Request, Source};
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_compile_permission::StringCompilationHost;
use jillclimb_cursor::{ConstructError, Cursor, FrameReturn, Origin};
use jillclimb_derived::{Derived, Fields};
use jillclimb_environment::{
    EnvironmentAccess, EnvironmentArena, EnvironmentId, Environments, EvaluationTarget,
    ScopeBuffer, TailScopes,
};
use jillclimb_extension::{
    Completion as HostCompletion, ExtensionHost, HostBuiltin, PendingCall, RealmSetup, Target,
};
use jillclimb_frames::{Arguments, Deferred, Frame, FrameStack, JobFrame, Stack, StackHost};
use jillclimb_functions::{Construction, Invocation};
use jillclimb_heap::{ArgumentList, Heap, HeapHost, ObjectKind};
use jillclimb_import_permission::ImportAttributes;
use jillclimb_intrinsic::{
    ArrayMethod, AsyncFunctionMethod, AsyncIteratorMethod, Builtin, DisposableMethod,
    FunctionMethod, GeneratorMethod, Intrinsic, JsonMethod, PromiseMethod,
};
use jillclimb_jobs::{
    AwaitOutput, Callbacks, Function as PromiseFunction, JobHost, Jobs, Resumption,
};
use jillclimb_policy::{Budget, Fault, Host, Stop};
use jillclimb_programs::{CodeId, Pending, ProgramHost, Programs, ScriptOrModule};
use jillclimb_promise_builtin::NextJob;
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

// Park exactly the slots read by the selector, with one shared output and
// no extra poll frame while property writes can grow the heap.
macro_rules! builtin {
    ($entry:ident, $vm:ident, $host:ident, $stack:ident, $view:ident, $method:expr, $call:ident) => {{
        let mut parked = Err(Fault::InvalidState);
        pin!(park_builtin(
            pin!(jillclimb_builtin::$entry(
                $host,
                $view.budget,
                $vm.heap,
                $method,
                $call
            )),
            $view.arguments,
            &mut parked,
        ))
        .await;
        match parked {
            Ok(ref step) => advance_builtin($host, $stack, step),
            Err(error) => Err(error),
        }
    }};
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
            Self::Native(native) => match native.site() {
                NativeOrigin::Call(site, ()) | NativeOrigin::Finishing(site) => match site.mode {
                    CallMode::Tail(Tail::Guest(id)) => Some(ActiveSource::Code(id)),
                    CallMode::Direct
                    | CallMode::Job
                    | CallMode::Construct(_)
                    | CallMode::Tail(Tail::Native) => None,
                },
                NativeOrigin::Job(_, job) => {
                    Some(job.source().map_or(ActiveSource::Detached, |source| {
                        ActiveSource::Code(source.code())
                    }))
                }
                NativeOrigin::HostBuiltin(..) | NativeOrigin::Instruction(..) => None,
            },
        }
    }

    /// The current snapshot format cannot represent native cleanup.
    pub const fn disposing(&self) -> bool {
        matches!(
            self,
            Self::Native(Native(NativeFrame::Bound(Bound {
                resume: Some(Resume::Method(Method::DisposeAsync(_))),
                ..
            })))
        )
    }

    /// The pending output of an awaited function or builtin. Async
    /// generator requests hold their capabilities in the request queue.
    pub fn callbacks<H>(&self, heap: &Heap<H>) -> Result<Option<Callbacks>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.await_output()
            .map(|output| heap.await_callbacks(output))
            .transpose()
    }

    pub const fn await_output(&self) -> Option<AwaitOutput> {
        match self {
            Self::Guest(cursor) => {
                if let FrameReturn::Async(body) = cursor.returns {
                    return Some(body.callbacks);
                }
            }
            Self::Native(Native(NativeFrame::Bound(bound))) => match &bound.resume {
                Some(Resume::Method(Method::ArrayAsync(state))) => return Some(state.callbacks()),
                Some(Resume::Method(Method::DisposeAsync(state))) => {
                    return Some(state.callbacks());
                }
                _ => {}
            },
            Self::Native(_) => {}
        }
        None
    }

    /// Await and async completion use private intrinsics, not guest calls.
    /// The continuation and its immediate callee still consume metered
    /// storage. A getter or species callback sees the callee's own frame,
    /// not this continuation, so it must pass normal call admission.
    fn invokes_async_intrinsic<H>(
        &self,
        heap: &Heap<H>,
        callee: &ObjectKind,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(callee, ObjectKind::Await { .. }) {
            return self.is_await_job(heap);
        }
        let Self::Native(Native(NativeFrame::Bound(Bound {
            origin: NativeOrigin::Instruction(..) | NativeOrigin::Finishing(_),
            resume: Some(Resume::Async(next)),
        }))) = self
        else {
            return Ok(false);
        };
        Ok(match next {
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
        })
    }

    /// Only the job that selected the private handler can resume an
    /// already admitted frame. A user-supplied reaction is a new call.
    fn is_await_job<H>(&self, heap: &Heap<H>) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Self::Native(Native(NativeFrame::Bound(Bound {
            origin: NativeOrigin::Job(_, JobDispatch::Continuation(_)),
            resume: Some(Resume::Method(Method::Promise(next))),
        }))) = self
        else {
            return Ok(false);
        };
        next.is_internal_handler(heap)
    }

    /// Restore the caller before resuming a suspended or re-entered
    /// operation. A native continuation can have no callee of its own.
    pub fn activate<'a, H>(
        &'a self,
        heap: &'a mut Heap<H>,
        env: &'a EnvironmentArena<impl ScopeBuffer, H::Error>,
    ) -> Result<RestoredCaller<'a>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let realm = match self {
            Self::Guest(cursor) => env.realm(cursor.base)?,
            Self::Native(native) => native.realm(),
        };
        heap.enter_realm(realm)?;
        Ok(RestoredCaller(PhantomData))
    }
}

/// The activation and heap stay borrowed while classifying the returned error.
pub struct RestoredCaller<'a>(PhantomData<&'a mut ()>);

impl RestoredCaller<'_> {
    pub const fn construct_error(self, reason: ConstructError) -> Flow {
        Flow::error(match reason {
            ConstructError::Primitive => ErrorKind::Type,
            ConstructError::Uninitialized => ErrorKind::Reference,
        })
    }
}

impl JobFrame for Activation {
    type JobContext = AdmittedJob;

    fn job(plan: AdmittedJob) -> Self {
        Self::Native(Native::new(NativeOrigin::Job(plan.realm, plan.dispatch)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Native(NativeFrame);

impl Native {
    const fn new(origin: NativeOrigin<Operands>) -> Self {
        Self(NativeFrame::Bound(Bound {
            origin,
            resume: None,
        }))
    }

    const fn called(realm: RealmId, target: Invocation, entry: &Entry) -> Self {
        let Invocation {
            callee,
            receiver,
            new_target,
            destination,
        } = target;
        let mode = match entry {
            Entry::Push => match new_target {
                Some(id) => CallMode::Construct(id),
                None => CallMode::Direct,
            },
            Entry::DirectJobCall => CallMode::Job,
            Entry::Replace(_, tail) => CallMode::Tail(*tail),
        };
        let site = CallSite {
            realm,
            mode,
            destination,
        };
        Self::new(NativeOrigin::Call(site, Operands { callee, receiver }))
    }

    const fn site(&self) -> NativeOrigin<()> {
        match &self.0 {
            NativeFrame::Bound(bound) => match bound.origin {
                NativeOrigin::Call(site, _) => NativeOrigin::Call(site, ()),
                NativeOrigin::HostBuiltin(realm, value) => NativeOrigin::HostBuiltin(realm, value),
                NativeOrigin::Instruction(realm, dest) => NativeOrigin::Instruction(realm, dest),
                NativeOrigin::Job(realm, job) => NativeOrigin::Job(realm, job),
                NativeOrigin::Finishing(site) => NativeOrigin::Finishing(site),
            },
            NativeFrame::Work { site, .. } | NativeFrame::Builtin(site, _) => {
                NativeOrigin::Call(*site, ())
            }
        }
    }

    const fn call_site<E>(&self) -> Result<CallSite, Fault<E>> {
        match self.site() {
            NativeOrigin::Call(site, ()) => Ok(site),
            NativeOrigin::HostBuiltin(..)
            | NativeOrigin::Instruction(..)
            | NativeOrigin::Finishing(_)
            | NativeOrigin::Job(..) => Err(Fault::InvalidState),
        }
    }

    const fn destination(&self) -> Option<Register> {
        match self.site() {
            NativeOrigin::Call(site, ()) | NativeOrigin::Finishing(site) => site.destination,
            NativeOrigin::Instruction(_, destination) => destination,
            NativeOrigin::HostBuiltin(..) | NativeOrigin::Job(..) => None,
        }
    }

    /// `IteratorClose` with an abrupt original completion ignores every
    /// result of the pending getter or return method.
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        match &self.0 {
            NativeFrame::Work { next, .. } => {
                next.as_ref().is_some_and(|n| n.preserves_throw(heap))
            }
            NativeFrame::Builtin(_, next) => next.as_ref().is_some_and(|n| n.preserves_throw(heap)),
            NativeFrame::Bound(bound) => {
                matches!(&bound.resume, Some(Resume::Method(Method::Collection(n))) if n.preserves_throw(heap))
            }
        }
    }

    /// A native caller retains its realm across a guest activation.
    pub const fn realm(&self) -> RealmId {
        match self.site() {
            NativeOrigin::Call(site, ()) | NativeOrigin::Finishing(site) => site.realm,
            NativeOrigin::HostBuiltin(realm, _)
            | NativeOrigin::Instruction(realm, _)
            | NativeOrigin::Job(realm, _) => realm,
        }
    }

    /// Only promise reaction jobs expose all native roots while a guest runs.
    pub const fn is_reaction(&self) -> bool {
        matches!(&self.0, NativeFrame::Bound(Bound {
            origin: NativeOrigin::Job(..),
            resume: Some(Resume::Method(Method::Promise(next))),
        }) if next.is_handler())
    }

    pub fn gc_reaction(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        let NativeFrame::Bound(Bound {
            origin: NativeOrigin::Job(realm, dispatch),
            resume: Some(Resume::Method(Method::Promise(next))),
        }) = &mut self.0
        else {
            return Err(Fault::Unsupported);
        };
        next.gc_handler(gc)?;
        *realm = RealmId::new(gc.index(jillclimb_gc::Space::Heap, realm.index())?);
        let (JobDispatch::Continuation(source) | JobDispatch::Call(source)) = dispatch;
        if let Some(source) = source {
            source.gc(gc)?;
        }
        Ok(())
    }

    /// Discard only continuations that have finished all observable work.
    /// Tail calls and admitted job calls can pass through bound functions and proxies.
    fn forwarding(&self) -> Option<(Option<Register>, Tail)> {
        let site = match &self.0 {
            NativeFrame::Builtin(site, Some(next)) if next.forwards() => site,
            NativeFrame::Bound(Bound {
                origin: NativeOrigin::Call(site, _),
                resume,
            }) if matches!(site.mode, CallMode::Tail(_) | CallMode::Job) => match resume {
                Some(Resume::Method(Method::Promise(next)))
                    if matches!(site.mode, CallMode::Job) && next.settles_element() =>
                {
                    site
                }
                Some(Resume::Method(Method::ProxyCall(next))) if next.forwards() => site,
                Some(Resume::Forward(next)) if next.forwards() => site,
                _ => return None,
            },
            NativeFrame::Bound(_) | NativeFrame::Work { .. } | NativeFrame::Builtin(..) => {
                return None;
            }
        };
        Some((site.destination, site.mode.forwarded()?))
    }

    /// A parked Array factory has no parent register or new target.
    pub const fn parked_array(
        &self,
    ) -> Option<(ObjectId, Value, &jillclimb_array_from_async::Resume)> {
        if let NativeFrame::Bound(Bound {
            origin:
                NativeOrigin::Call(
                    CallSite {
                        mode: CallMode::Direct,
                        destination: None,
                        ..
                    },
                    target,
                ),
            resume: Some(Resume::Method(Method::ArrayAsync(next))),
        }) = &self.0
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
        let site = CallSite {
            realm,
            destination: None,
            mode: CallMode::Direct,
        };
        Self(NativeFrame::Bound(Bound {
            origin: NativeOrigin::Call(site, Operands { callee, receiver }),
            resume: Some(Resume::Method(Method::ArrayAsync(next))),
        }))
    }

    /// Keep the request's promise below the generator until it yields
    /// control. A receiver with the wrong brand still gets this promise.
    pub fn generator_receiver<E>(&mut self, promise: ObjectId) -> Result<Value, Fault<E>> {
        let NativeFrame::Bound(bound) = &mut self.0 else {
            return Err(Fault::InvalidState);
        };
        let target = bound.target()?;
        if bound.resume.is_some() || target.new_target.is_some() {
            return Err(Fault::InvalidState);
        }
        bound.resume = Some(Resume::Async(AfterAsync::Return(Some(promise))));
        Ok(target.receiver)
    }

    /// A completed generator still awaits the argument of a return
    /// request. No guest instruction or lexical environment remains.
    pub const fn awaiting_return(realm: RealmId, owner: ObjectId) -> Self {
        Self(NativeFrame::Bound(Bound {
            origin: NativeOrigin::Instruction(realm, None),
            resume: Some(Resume::Async(AfterAsync::Returned(owner))),
        }))
    }

    /// Only the completed generator's native return frame can drain
    /// requests without a callee or a consumer.
    pub const fn draining(&self) -> Option<ObjectId> {
        if let NativeFrame::Bound(Bound {
            resume: Some(Resume::Async(AfterAsync::Returned(owner))),
            origin: NativeOrigin::Instruction(_, None),
        }) = self.0
        {
            Some(owner)
        } else {
            None
        }
    }

    /// An internal await frame has no consumer register of its own.
    /// A native builtin that returns a promise may take its destination
    /// and expose the promise only at its first successful suspension.
    pub fn park_output<H>(
        &mut self,
        heap: &Heap<H>,
    ) -> Result<(Option<Register>, Value), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let NativeFrame::Bound(Bound {
            origin: NativeOrigin::Call(site, _),
            resume: Some(Resume::Method(method)),
        }) = &mut self.0
        {
            let output = if let Method::ArrayAsync(state) = method {
                state.take_output(heap)?
            } else if let Method::DisposeAsync(state) = method {
                state.take_output(heap)?
            } else {
                return Err(Fault::InvalidState);
            };
            site.mode = CallMode::Direct;
            return Ok((site.destination.take(), output));
        }
        if self.draining().is_none() {
            return Err(Fault::InvalidState);
        }
        Ok((None, Value::Undefined))
    }

    /// Select without taking the continuation. The consumer rechecks
    /// the live frame before borrowing its continuation and arguments.
    pub const fn reply(&self, result: Result<Value, Value>) -> NativeReply {
        match self.0 {
            NativeFrame::Builtin(..) => NativeReply::Builtin(BuiltinReply(result)),
            NativeFrame::Bound(Bound {
                resume: Some(Resume::Method(Method::Json(_))),
                ..
            }) => NativeReply::Json(JsonReply(result)),
            NativeFrame::Bound(_) => NativeReply::Method(MethodReply(result)),
            NativeFrame::Work { .. } => NativeReply::Work(GuestWorkReply(result)),
        }
    }
}

pub struct JsonReply(Result<Value, Value>);
pub struct MethodReply(Result<Value, Value>);
pub struct GuestWorkReply(Result<Value, Value>);
pub struct BuiltinReply(Result<Value, Value>);

/// Select a dispatcher from the activated frame. Polling a built-in
/// must not retain the unrelated bound-method and work stacks.
#[must_use]
pub enum NativeReply {
    Json(JsonReply),
    Method(MethodReply),
    Work(GuestWorkReply),
    Builtin(BuiltinReply),
}

/// Once a builtin has saved its own operands, only the return site is
/// needed. Keeping another receiver would grow every metered stack frame.
#[derive(Clone, Copy, Debug)]
enum NativeFrame {
    Bound(Bound),
    Work {
        site: CallSite,
        next: Option<ParkedWork>,
        prepared: bool,
    },
    Builtin(CallSite, Option<jillclimb_builtin::Parked>),
}

#[derive(Clone, Copy, Debug)]
struct Bound {
    origin: NativeOrigin<Operands>,
    resume: Option<Resume>,
}

impl Bound {
    const fn target<E>(&self) -> Result<Invocation, Fault<E>> {
        let NativeOrigin::Call(site, target) = self.origin else {
            return Err(Fault::InvalidState);
        };
        Ok(Invocation {
            callee: target.callee,
            receiver: target.receiver,
            new_target: site.mode.new_target(),
            destination: site.destination,
        })
    }

    const fn json_call<'a>(&'a self, args: &'a [Value]) -> Option<Call<'a>> {
        if let NativeOrigin::HostBuiltin(_, args) = &self.origin {
            return Some(Call {
                receiver: Value::Undefined,
                new_target: None,
                args,
            });
        }
        self.call(args)
    }

    const fn call<'a>(&self, args: &'a [Value]) -> Option<Call<'a>> {
        let NativeOrigin::Call(site, target) = self.origin else {
            return None;
        };
        Some(Call {
            receiver: target.receiver,
            new_target: site.mode.new_target(),
            args,
        })
    }
}

/// An instruction without a destination still does not have the authority
/// of a Promise job. Only calls can replace a tail caller.
#[derive(Clone, Copy, Debug)]
enum NativeOrigin<T> {
    Call(CallSite, T),
    /// Host-selected JSON owns one input. It never borrows guest argument storage.
    HostBuiltin(RealmId, [Value; 1]),
    Instruction(RealmId, Option<Register>),
    // Settlement still needs the caller's realm, destination and source,
    // but it can no longer forward the original receiver or arguments.
    Finishing(CallSite),
    Job(RealmId, JobDispatch),
}

#[derive(Clone, Copy, Debug)]
struct CallSite {
    realm: RealmId,
    destination: Option<Register>,
    mode: CallMode,
}

#[derive(Clone, Copy, Debug)]
struct Operands {
    callee: ObjectId,
    receiver: Value,
}

// A constructor must keep its caller. It cannot also carry the source
// of a frame removed by tail-call elimination.
#[derive(Clone, Copy, Debug)]
enum CallMode {
    Direct,
    Job,
    Construct(ObjectId),
    Tail(Tail),
}

impl CallMode {
    const fn new_target(self) -> Option<ObjectId> {
        match self {
            Self::Construct(id) => Some(id),
            Self::Direct | Self::Job | Self::Tail(_) => None,
        }
    }

    const fn forwarded(self) -> Option<Tail> {
        match self {
            Self::Direct | Self::Job => Some(Tail::Native),
            Self::Tail(tail) => Some(tail),
            Self::Construct(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Host(PendingCall),
    Async(AfterAsync),
    Checkpoint,
    Method(Method),
    Copy(jillclimb_copy_properties::Resume),
    Forward(jillclimb_vm_forward::Resume),
    Prototype(jillclimb_constructor_prototype::Lookup),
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
        let sent = view
            .arguments
            .values()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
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
    Start(Option<EvaluationTarget>),
    Value(Value),
    Park(ObjectId),
    FinishDisposal {
        output: DisposalOutput,
        destination: Option<Register>,
        resolution: Result<ObjectId, Value>,
    },
    Resume(AwaitReaction),
    Finish(Result<Value, Value>),
}

/// A direct call by a Promise job. Consume this before checking the
/// suspended frame against the live handler pair and settlement.
pub struct AwaitReaction {
    delivery: jillclimb_heap::PendingGetter<(ObjectId, Value)>,
}

impl AwaitReaction {
    pub const fn into_parts(self) -> jillclimb_heap::PendingGetter<(ObjectId, Value)> {
        self.delivery
    }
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

/// Hold the selected queue entry through stack admission and publication.
/// The admitted frame and callback can only come from that entry.
struct SelectedJob<'a, H: JobHost> {
    queued: NextJob<'a, H>,
    frame: AdmittedJob,
}

impl<'a, H> SelectedJob<'a, H>
where
    H: HeapHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + StackHost<Activation, StackError = <H as Host>::Error>,
{
    fn admit(host: &H, stack: &Stack<'_, H, Activation>, queued: NextJob<'a, H>) -> Option<Self> {
        let context = queued.context();
        let dispatch = if queued.is_continuation() {
            JobDispatch::Continuation(context.source)
        } else if Entry::Push.exhausted(host, stack) {
            return None;
        } else {
            JobDispatch::Call(context.source)
        };
        Some(Self {
            queued,
            frame: AdmittedJob {
                realm: context.realm,
                dispatch,
            },
        })
    }

    async fn dispatch(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        heap: &mut Heap<H>,
    ) -> Result<Flow, Fault<H::Error>> {
        heap.enter_realm(self.frame.realm)?;
        pin!(stack.push_job(host, self.frame)).await?;
        let step = pin!(self.queued.start(host, stack.budget(), heap)).await?;
        advance(host, stack, &step, |next| {
            Resume::Method(Method::Promise(next))
        })
    }
}

/// Consumed to create one job frame. Its handler and result resolver
/// use the same reserved depth until that job leaves the stack.
pub struct AdmittedJob {
    realm: RealmId,
    dispatch: JobDispatch,
}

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
    InvokeBuiltin(BuiltinCall),
    Checkpoint,
    Super(SuperCall),
    Invoke(Invocation, Input),
    /// The native frame owns the arguments. Poll the handler after the
    /// invocation and frame setup futures have returned.
    Dispatch(Dispatch),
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

/// Only native frame setup selects a handler. Keep this choice across
/// the return to the dispatch loop instead of resolving the method twice.
pub struct Dispatch(Deferred<jillclimb_heap::PendingGetter<Handler>>);

/// Retain the checked host argument with both issuing stores until frame setup.
pub struct BuiltinCall(
    Deferred<jillclimb_heap::PendingGetter<PendingIntegers<(HostBuiltin, Value)>>>,
);

enum Handler {
    Json(PendingIntegers<JsonMethod>),
    Work(jillclimb_builtin_work::Method),
    Native(ObjectKind, Invocation),
    Array(ArrayMethod, Invocation),
}

impl Flow {
    /// A saved completion belongs to the closing iterator, independently
    /// of the callback result. Otherwise check for immediate replacement
    /// or a deferred argument/prototype conversion in the Function constructor.
    pub fn propagates_throw(&self, result: Result<Value, Value>, saved: bool) -> bool {
        match self {
            Self::Complete(_, Err(reason)) => saved || result.is_err_and(|v| v.same_value(*reason)),
            Self::Dynamic(Dynamic::Function(FunctionCall::Resume(_, Err(_)))) => true,
            Self::Complete(_, Ok(_))
            | Self::Dynamic(_)
            | Self::Call(_)
            | Self::Async(_)
            | Self::Generator(_)
            | Self::Run
            | Self::Error(_) => false,
        }
    }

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
        let caller = self.caller(host, stack, root, &mut retained)?;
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
                let outcome =
                    pin!(request.begin(host, stack.budget(), heap, environments, programs, caller))
                        .await?;
                Self::save_root(host, stack, retained)?;
                pin!(Self::enter(host, stack, heap, outcome)).await
            }
            Self::Function(function) => {
                if matches!(function, FunctionCall::Start(..)) {
                    let count = stack.top()?.arguments.values().len();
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

    // Resolve the active program and retire an indirect eval's native
    // activation before entering the compiler. In particular, keep the
    // popped frame off the native stack during literal conversion.
    fn caller<'a, H>(
        &self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        root: Option<&'a Program<&'a [u8]>>,
        retained: &'a mut Option<CodeId>,
    ) -> Result<Caller<'a>, Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        // OrdinaryFunctionCreate and PerformEval inherit the active script
        // or module even across forwarding built-ins such as Reflect.apply.
        let caller = match ActiveSource::nearest(host, stack)? {
            ActiveSource::Detached => Caller::Detached,
            ActiveSource::Code(id) => Caller::Retained(id),
            ActiveSource::Borrowed => Caller::Script(root.ok_or(Fault::InvalidState)?, retained),
        };
        // An indirect call can carry the replaced guest's source.
        // Direct eval still needs its caller's lexical environment.
        if matches!(self, Self::Eval(_)) && matches!(stack.top()?.context, Activation::Native(_)) {
            stack.pop()?;
        }
        Ok(caller)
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
    pub epochs: &'a jillclimb_host_value::Epochs,
    pub collections: &'a mut Collections<H>,
    pub json: &'a mut jillclimb_json_builtin::Work<H>,
}

impl<H> Calls<'_, H>
where
    H: BuiltinHost
        + ExtensionHost
        + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
        + ProgramHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + StackHost<Activation, StackError = <H as Host>::Error>
        + BigIntHost
        + BufferHost
        + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    async fn extension(
        &mut self,
        budget: &mut Budget,
        target: Target,
        call: jillclimb_extension::HostFrame<'_>,
    ) -> Result<jillclimb_extension::Response, Fault<H::Error>> {
        pin!(jillclimb_extension::invoke(
            self.host,
            budget,
            self.heap,
            jillclimb_extension::HostStores {
                integers: self.integers,
                buffers: self.buffers,
                collections: self.collections,
                roots: Some(self.roots),
                epoch: self.epochs.current().ok_or(Fault::Overflow)?,
            },
            target,
            call
        ))
        .await
    }

    /// Apply the checked response after releasing the host operation.
    async fn host_result(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        result: jillclimb_extension::Response,
    ) -> Result<Flow, Fault<H::Error>> {
        let done = match result.into_completion() {
            HostCompletion::Return(value) => BuiltinStep::Return(value),
            HostCompletion::Throw(value) => BuiltinStep::Throw(value),
            HostCompletion::Call {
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
            HostCompletion::CallBuiltin {
                builtin,
                value,
                resume,
            } => {
                let call = self
                    .heap
                    .suspend_getter(self.integers.suspend((builtin, value))?)?;
                let Activation::Native(Native(NativeFrame::Bound(native))) = stack.top()?.context
                else {
                    return Err(Fault::InvalidState);
                };
                native.resume = Some(Resume::Host(resume));
                return Ok(Flow::Call(CallAction::InvokeBuiltin(BuiltinCall(
                    stack.defer(call)?,
                ))));
            }
            HostCompletion::CollectGarbage => {
                pin!(self.collections.collect(self.host, stack.budget())).await?;
                pin!(self.heap.collect(self.host, stack.budget())).await?;
                BuiltinStep::Return(Value::Undefined)
            }
            HostCompletion::RunPromiseJobs => return Ok(Flow::Call(CallAction::Checkpoint)),
            HostCompletion::Error(kind) => BuiltinStep::Error(kind),
            HostCompletion::CreateRealm(setup) => return Ok(Flow::Dynamic(Dynamic::Realm(setup))),
            HostCompletion::EvaluateScript(source) => {
                let Activation::Native(Native(NativeFrame::Bound(native))) = stack.top()?.context
                else {
                    return Err(Fault::InvalidState);
                };
                let target = native.target()?;
                let script = Eval::script(source, target.destination);
                return Ok(Flow::Dynamic(Dynamic::Eval(script)));
            }
            HostCompletion::DetachArrayBuffer { buffer, key } => {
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

    /// Enter the nested call after releasing the host request.
    pub async fn start_builtin(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        call: BuiltinCall,
    ) -> Result<Flow, Fault<H::Error>> {
        let (builtin, value) = stack
            .enter_deferred(call.0)?
            .enter(self.heap)?
            .enter(self.integers)?;
        let method = match builtin {
            HostBuiltin::JsonParse => JsonMethod::Parse,
            HostBuiltin::JsonStringify => JsonMethod::Stringify,
        };
        stack.budget().charge_fuel(self.host, 1).await?;
        self.environments.expose_call();
        if Entry::Push.exhausted(self.host, stack) {
            return Ok(Flow::Error(GuestError::StackOverflow));
        }
        let selected = self
            .heap
            .suspend_getter(Handler::Json(self.integers.suspend(method)?))?;
        let native = Native::new(NativeOrigin::HostBuiltin(self.heap.realm(), [value]));
        pin!(stack.push(
            self.host,
            Activation::Native(native),
            0,
            // Keep the same argument window, fuel and growth charges.
            // Only the inline copy is authoritative for JSON.
            Arguments::Values(&[value])
        ))
        .await?;
        Ok(Flow::Call(CallAction::Dispatch(Dispatch(
            stack.defer(selected)?,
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
            && (stack.is_empty()
                || !stack
                    .top()?
                    .context
                    .invokes_async_intrinsic(self.heap, &kind)?)
        {
            return Ok(Flow::Error(GuestError::StackOverflow));
        }
        let args = match args {
            CallArgs::Ready(args) => args,
            CallArgs::Own(query, object, key) => {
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
                            let frame = Activation::Native(Native::called(
                                self.heap.realm(),
                                target,
                                &entry,
                            ));
                            pin!(stack.push(host, frame, 0, args)).await?;
                            return advance(host, stack, &step, Resume::Prototype);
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
        Ok(self
            .programs
            .linked_function(self.heap, code, function)?
            .kind)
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
            SuperCall::Constructor(dst) => {
                Ok(Flow::Complete(Some(dst), Ok(derived.constructor()?)))
            }
            SuperCall::Invoke(mut target, input) => {
                target.new_target = Some(derived.new_target());
                Ok(Flow::Call(CallAction::Invoke(target, input)))
            }
            SuperCall::Bind(object) => {
                let step = pin!(derived.bind(host, view.budget, object)).await?;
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
            Activation::Native(Native(NativeFrame::Bound(Bound {
                origin: NativeOrigin::Job(_, JobDispatch::Call(_)),
                ..
            })))
        ) {
            return Ok(Entry::DirectJobCall);
        }
        if let Activation::Native(native) = view.context
            && let Some((destination, tail)) = native.forwarding()
            && target.destination.is_none()
        {
            target.destination = destination;
            return Ok(Entry::Replace(None, tail));
        }
        if let Activation::Guest(caller) = view.context
            && caller.function.is_some()
            && let FrameReturn::Ordinary(destination) = caller.returns
            && let Some(dst) = target.destination
        {
            let code = caller.code.ok_or(Fault::InvalidState)?;
            let program = self.programs.invocation(view.budget, self.heap, code)?;
            if jillclimb_tail_call::returns_call(self.host, view.budget, &program, caller, dst)
                .map_err(jillclimb_policy::Stop::fault)?
            {
                target.destination = destination;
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
                jillclimb_vm_forward::list(host, self.heap, stack, target, list)?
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
        let target = Invocation {
            callee: target.callee,
            receiver: target.receiver,
            new_target,
            destination: target.destination,
        };
        let Some((mut context, meta)) = pin!(target.enter(
            host,
            stack.budget(),
            self.heap,
            self.environments,
            self.programs,
        ))
        .await?
        else {
            return Ok(Flow::error(ErrorKind::Type));
        };
        if self
            .programs
            .is_adapter(context.code.ok_or(Fault::InvalidState)?)?
        {
            let replaced = if let Entry::Replace(_, Tail::Guest(id)) = entry {
                Some(id)
            } else {
                None
            };
            context.origin = Origin::Adapter { replaced };
        }
        let registers = usize::try_from(meta.registers).map_err(|_| Fault::Overflow)?;
        let previous = match entry {
            Entry::Replace(base, _) => base,
            Entry::Push | Entry::DirectJobCall => None,
        };
        pin!(entry.enter(host, stack, &Activation::Guest(context), registers, args)).await?;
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
            let selected = self.heap.suspend_getter(Handler::Work(method))?;
            return Ok(Flow::Call(CallAction::Dispatch(Dispatch(
                stack.defer(selected)?,
            ))));
        }
        if let ObjectKind::Builtin(builtin) = kind
            && let Some(method) = Resumer::builtin(builtin)
        {
            return method.call(stack, target, matches!(builtin, Builtin::AsyncFunction(_)));
        }
        if let ObjectKind::Await { .. } = kind {
            return self.resume_await(stack);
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
                args: view.arguments.values(),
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
        // Work and asynchronous array methods were handled above. Keep
        // ordinary array writes off the specialized dispatcher stack.
        // Iterator next still needs view dispatch for typed arrays.
        let handler = if let ObjectKind::Builtin(Builtin::Array(method)) = kind
            && method != ArrayMethod::Next
        {
            Handler::Array(method, target)
        } else if let ObjectKind::Builtin(Builtin::Json(method)) = kind {
            Handler::Json(self.integers.suspend(method)?)
        } else {
            Handler::Native(kind, target)
        };
        let selected = self.heap.suspend_getter(handler)?;
        Ok(Flow::Call(CallAction::Dispatch(Dispatch(
            stack.defer(selected)?,
        ))))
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
        let meta = self.programs.linked_function(self.heap, code, function)?;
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
            let caller = self.programs.linked_function(
                self.heap,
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
        let copy = pin!(jillclimb_arguments::create(
            &mut bindings,
            self.programs,
            function,
            args.values,
            None,
        ))
        .await?;
        Ok(BuiltinStep::Return(Value::Object(copy)))
    }

    /// The native frame is ready. Isolate handler polling from frame
    /// preparation and forwarding to bound the native stack in debug builds.
    pub async fn dispatch(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        dispatch: Dispatch,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        match stack.enter_deferred(dispatch.0)?.enter(self.heap)? {
            Handler::Json(method) => {
                let method = method.enter(self.integers)?;
                pin!(self.dispatch_json(stack, method)).await
            }
            Handler::Work(method) => pin!(self.work(stack, Work::Begin(method), false)).await,
            Handler::Array(method, target) => {
                pin!(self.dispatch_array(stack, method, target)).await
            }
            Handler::Native(kind, target) => pin!(self.dispatch_native(stack, kind, target)).await,
        }
    }

    // Work handlers can allocate a buffer while constructing its view. Keep
    // the unrelated native argument and forwarding temporaries off that stack.
    async fn dispatch_native(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        kind: ObjectKind,
        target: Invocation,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        let host = self.host;
        if let ObjectKind::Builtin(Builtin::Function(
            method @ (FunctionMethod::Caller | FunctionMethod::Arguments),
        )) = kind
        {
            let step = pin!(self.legacy_function(stack, method, target.receiver)).await?;
            return complete(host, stack, step);
        }
        let view = stack.top()?;
        let call = Call {
            receiver: target.receiver,
            new_target: target.new_target,
            args: view.arguments.values(),
        };
        if let ObjectKind::Builtin(builtin) = kind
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
        } else if matches!(kind, ObjectKind::PromiseFunction(_)) {
            let callee = self.heap.suspend_getter(target.callee)?;
            invoke!(
                output,
                Method::Promise,
                jillclimb_promise_builtin::invoke(
                    host,
                    view.budget,
                    self.heap,
                    self.jobs,
                    callee,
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
        } else if matches!(kind, ObjectKind::Proxy { .. }) {
            invoke!(
                output,
                Method::ProxyCall,
                jillclimb_proxy_call::begin(host, view.budget, self.heap, target.callee, call)
            );
        } else if matches!(
            kind,
            ObjectKind::HostFunction(..) | ObjectKind::HostMethod { .. }
        ) {
            let response = pin!(self.extension(
                view.budget,
                Target::Start(target.callee),
                jillclimb_extension::HostFrame {
                    receiver: call.receiver,
                    new_target: call.new_target,
                    args: view.arguments
                }
            ))
            .await?;
            return pin!(self.host_result(stack, response)).await;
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
        } else if let ObjectKind::FormatFunction(formatter) = kind {
            return builtin!(format, self, host, stack, view, formatter, call);
        } else if let ObjectKind::Builtin(builtin) = kind {
            return builtin!(begin, self, host, stack, view, builtin, call);
        } else {
            return Err(Fault::Unsupported);
        }
        match output {
            Ok(ref step) => advance(host, stack, step, Into::into),
            Err(error) => Err(error),
        }
    }

    async fn dispatch_json(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: JsonMethod,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Native(Native(NativeFrame::Bound(native))) = view.context else {
            return Err(Fault::InvalidState);
        };
        let call = native
            .json_call(view.arguments.values())
            .ok_or(Fault::InvalidState)?;
        jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
        let context = jillclimb_json_builtin::Context::new(host, view.budget, self.integers)?;
        let step = pin!(jillclimb_json_builtin::begin(
            context,
            view.budget,
            self.heap,
            self.json,
            method,
            call
        ))
        .await?;
        advance(host, stack, &step, |next| {
            Resume::Method(Method::Json(next))
        })
    }

    // Leave specialized frames before polling the general builtin. It may
    // grow a property table or resume a getter on a small native stack.
    async fn dispatch_array(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: ArrayMethod,
        target: Invocation,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
    {
        let host = self.host;
        let view = stack.top()?;
        let call = Call {
            receiver: target.receiver,
            new_target: target.new_target,
            args: view.arguments.values(),
        };
        builtin!(begin, self, host, stack, view, Builtin::Array(method), call)
    }

    fn resume_await(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
    ) -> Result<Flow, Fault<H::Error>> {
        let sent = stack
            .top()?
            .arguments
            .values()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        let Activation::Native(native) = stack.pop()? else {
            return Err(Fault::InvalidState);
        };
        // Dropping an intervening tail caller cannot make its call a
        // direct invocation of an intrinsic reaction by a Promise job.
        let NativeFrame::Bound(Bound {
            origin:
                NativeOrigin::Call(
                    CallSite {
                        mode: CallMode::Direct,
                        ..
                    },
                    target,
                ),
            ..
        }) = native.0
        else {
            return Ok(Flow::error(ErrorKind::Type));
        };
        if stack.is_empty() || !stack.top()?.context.is_await_job(self.heap)? {
            return Ok(Flow::error(ErrorKind::Type));
        }
        Ok(Flow::Async(Async::Resume(AwaitReaction {
            delivery: self.heap.suspend_getter((target.callee, sent))?,
        })))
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
        self.heap.check_jobs(self.jobs, stack.budget())?;
        let queued = NextJob::select(self.jobs)?.ok_or(Fault::InvalidState)?;
        let Some(admitted) = SelectedJob::admit(self.host, stack, queued) else {
            return Ok(None);
        };
        mark();
        pin!(admitted.dispatch(self.host, stack, self.heap))
            .await
            .map(Some)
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
        self.heap.check_jobs(self.jobs, stack.budget())?;
        let Some(queued) = NextJob::at_checkpoint(self.jobs, self.heap)? else {
            return complete(self.host, stack, BuiltinStep::Return(Value::Undefined));
        };
        stack.budget().charge_fuel(self.host, 1).await?;
        let Some(admitted) = SelectedJob::admit(self.host, stack, queued) else {
            return complete(self.host, stack, BuiltinStep::Return(Value::Undefined));
        };
        let Activation::Native(Native(NativeFrame::Bound(native))) = stack.top()?.context else {
            return Err(Fault::InvalidState);
        };
        native.resume = Some(Resume::Checkpoint);
        pin!(admitted.dispatch(self.host, stack, self.heap)).await
    }

    /// Resume work without retaining the bound-method dispatcher while
    /// polling getters, formatting results or resuming a module job.
    pub async fn resume_work(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        GuestWorkReply(result): GuestWorkReply,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Native(Native(NativeFrame::Work { next, prepared, .. })) = view.context
        else {
            return Err(Fault::InvalidState);
        };
        let next = next.take().ok_or(Fault::InvalidState)?;
        let prepared = *prepared;
        pin!(self.work(
            stack,
            Work::Resume(&WorkReply::Guest(next, result)),
            prepared
        ))
        .await
    }

    /// Use one frame view for both continuation and arguments, without
    /// retaining the independent work and bound-method dispatcher.
    pub async fn resume_builtin(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        BuiltinReply(result): BuiltinReply,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + ImportAttributes,
    {
        let view = stack.top()?;
        let Activation::Native(Native(NativeFrame::Builtin(_, next))) = view.context else {
            return Err(Fault::InvalidState);
        };
        let host = self.host;
        let Some(next) = next.take().and_then(|next| next.in_frame(view.arguments)) else {
            return Err(Fault::InvalidState);
        };
        let mut parked = Err(Fault::InvalidState);
        pin!(park_builtin(
            pin!(jillclimb_builtin::resume(
                host,
                view.budget,
                self.heap,
                next,
                result
            )),
            view.arguments,
            &mut parked,
        ))
        .await;
        match parked {
            Ok(ref step) => advance_builtin(host, stack, step),
            Err(error) => Err(error),
        }
    }

    /// JSON getters and conversions resume without retaining the method
    /// dispatcher on the native poll stack.
    pub async fn resume_json(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        JsonReply(result): JsonReply,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let view = stack.top()?;
        let Activation::Native(Native(NativeFrame::Bound(native))) = view.context else {
            return Err(Fault::InvalidState);
        };
        let Some(Resume::Method(Method::Json(next))) = native.resume else {
            return Err(Fault::InvalidState);
        };
        native.resume = None;
        let call = native
            .json_call(view.arguments.values())
            .ok_or(Fault::InvalidState)?;
        jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
        let (Ok(value) | Err(value)) = result;
        self.heap.check_value(value)?;
        let context = jillclimb_json_builtin::Context::new(host, view.budget, self.integers)?;
        let step = pin!(jillclimb_json_builtin::resume(
            context,
            view.budget,
            self.heap,
            self.json,
            next,
            result
        ))
        .await?;
        advance(host, stack, &step, |next| {
            Resume::Method(Method::Json(next))
        })
    }

    pub async fn resume_method(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        MethodReply(result): MethodReply,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: ClockHost<<H as Host>::Error> + ImportAttributes,
    {
        let view = stack.top()?;
        let Activation::Native(native) = view.context else {
            return Err(Fault::InvalidState);
        };
        let host = self.host;
        let mut output = Err(Fault::InvalidState);
        // Use the same frame view for the continuation and its arguments.
        // Polling a second dispatcher here would also retain both frames.
        let NativeFrame::Bound(native) = &mut native.0 else {
            return Err(Fault::InvalidState);
        };
        let Some(resume) = native.resume.take() else {
            return Err(Fault::InvalidState);
        };
        match resume {
            Resume::Host(resume) => {
                let target = Target::Resume(resume, result);
                let Some(call) = native.call(view.arguments.values()) else {
                    return Err(Fault::InvalidState);
                };
                let response = pin!(self.extension(
                    view.budget,
                    target,
                    jillclimb_extension::HostFrame {
                        receiver: call.receiver,
                        new_target: call.new_target,
                        args: view.arguments
                    }
                ))
                .await?;
                return pin!(self.host_result(stack, response)).await;
            }
            Resume::Checkpoint => {
                return match result {
                    // Admission guarantees the job handles guest throws.
                    // A broken guarantee must never expose a job value here.
                    Err(_) => Err(Fault::InvalidState),
                    Ok(_) => Ok(Flow::Call(CallAction::Checkpoint)),
                };
            }
            Resume::Async(next) => {
                let dst = match native.origin {
                    NativeOrigin::Instruction(_, dst) => dst,
                    NativeOrigin::Finishing(site) | NativeOrigin::Call(site, _) => site.destination,
                    NativeOrigin::HostBuiltin(..) | NativeOrigin::Job(..) => {
                        return Err(Fault::InvalidState);
                    }
                };
                return next.complete(stack, dst, result);
            }
            Resume::Dynamic(next) => {
                let function = FunctionCall::Resume(next, result);
                return Ok(Flow::Dynamic(Dynamic::Function(function)));
            }
            Resume::Method(Method::Enumerate(next)) => invoke!(
                output,
                |next| Resume::Method(Method::Enumerate(next)),
                jillclimb_enumerate::resume(host, view.budget, self.heap, next, result)
            ),
            Resume::Method(Method::Import(next)) => invoke!(
                output,
                |next| Resume::Method(Method::Import(next)),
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
            Resume::Method(Method::Buffer(next)) => invoke!(
                output,
                |next| Resume::Method(Method::Buffer(next)),
                jillclimb_view_vm::resume(self.agent, &mut self.views(view.budget), next, result)
            ),
            Resume::Method(Method::ArrayAsync(ref next)) => {
                return pin!(self.async_method(stack, Awaiting::Array(Some((next, result))))).await;
            }
            Resume::Method(Method::IteratorDispose(ref next)) => {
                return pin!(
                    self.async_method(stack, Awaiting::IteratorDispose(Some((next, result))))
                )
                .await;
            }
            Resume::Method(Method::DisposeAsync(ref next)) => {
                return pin!(self.async_method(stack, Awaiting::Dispose(Some((next, result)))))
                    .await;
            }
            Resume::Method(Method::Json(_)) => {
                native.resume = Some(resume);
                return Err(Fault::InvalidState);
            }
            Resume::Method(Method::AsyncIterator(next)) => invoke!(
                output,
                |next| Resume::Method(Method::AsyncIterator(next)),
                next.resume(host, view.budget, self.heap, self.jobs, result)
            ),
            Resume::Method(Method::Promise(next)) => invoke!(
                output,
                |next| Resume::Method(Method::Promise(next)),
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
            Resume::Method(Method::Numeric(next)) => {
                if !matches!(native.origin, NativeOrigin::Call(..)) {
                    return Err(Fault::InvalidState);
                }
                invoke!(
                    output,
                    |next| Resume::Method(Method::Numeric(next)),
                    jillclimb_numeric_call::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.integers,
                        next,
                        result
                    )
                );
            }
            Resume::Method(Method::Collection(next)) => {
                invoke!(
                    output,
                    |next| Resume::Method(Method::Collection(next)),
                    jillclimb_collection_builtin::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.collections,
                        next,
                        result
                    )
                );
            }
            Resume::Method(Method::Temporal(next)) => {
                native.target()?;
                invoke!(
                    output,
                    |next| Resume::Method(Method::Temporal(next)),
                    jillclimb_temporal_builtin::resume(
                        host,
                        view.budget,
                        self.heap,
                        self.integers,
                        next,
                        result
                    )
                );
            }
            Resume::Method(Method::ProxyCall(next)) => {
                let Some(call) = native.call(view.arguments.values()) else {
                    return Err(Fault::InvalidState);
                };
                invoke!(
                    output,
                    |next| Resume::Method(Method::ProxyCall(next)),
                    jillclimb_proxy_call::resume(
                        host,
                        view.budget,
                        self.heap,
                        next,
                        call.args,
                        result
                    )
                );
            }
            Resume::Fields(next) => return self.resume_fields(stack, next, result),
            Resume::Prototype(lookup) => match result {
                Err(reason) => return complete(host, stack, BuiltinStep::Throw(reason)),
                Ok(value) => {
                    let mut target = native.target()?;
                    let Some(selection) =
                        lookup.finish_with_target(host, view.budget, self.heap, value)?
                    else {
                        return complete(host, stack, BuiltinStep::Error(ErrorKind::Type));
                    };
                    target.new_target = Some(selection.target);
                    let construction = Construction::Base {
                        target: selection.target,
                        prototype: selection.prototype,
                    };
                    // The forwarding frame retains the original destination,
                    // so the constructor needs another frame after the getter.
                    native.resume = Some(Resume::Forward(jillclimb_vm_forward::Resume::forwarded(
                        self.heap,
                    )?));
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
            Resume::Forward(next) => invoke!(
                output,
                Resume::Forward,
                jillclimb_vm_forward::resume(host, self.heap, stack, next, result)
            ),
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
        let Activation::Native(Native(NativeFrame::Bound(native))) = view.context else {
            return Err(Fault::InvalidState);
        };
        let Some(call) = native.call(view.arguments.values()) else {
            return Err(Fault::InvalidState);
        };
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
                        request(call, next),
                        check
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
                        request(call, next)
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
                        request(call, next)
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
                let (capability, initial) = owner.settlement(self.heap)?;
                AfterAsync::Return(initial).settle(capability.callbacks, result)
            }
            Ok(AsyncStep::AwaitDisposal(value, output)) => {
                output.check(self.heap, view.budget)?;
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
        let NativeOrigin::Call(site, _) = native.origin else {
            return Err(Fault::InvalidState);
        };
        native.origin = NativeOrigin::Finishing(site);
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

    /// Only native frames may grow. A guest callback returns through
    /// normal dispatch with the same arguments and scratch window.
    async fn work(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        input: Work<'_>,
        mut prepared: bool,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let mut work = input;
        let mut reply;
        loop {
            let view = stack.top()?;
            let Activation::Native(native) = view.context else {
                return Err(Fault::InvalidState);
            };
            view.budget.charge_fuel(host, 1).await?;
            let context = jillclimb_builtin_work::Context {
                host,
                integers: self.integers,
                buffers: self.buffers,
                programs: self.programs,
            };
            let step = match work {
                Work::Begin(method) => {
                    let NativeFrame::Bound(bound) = &native.0 else {
                        return Err(Fault::InvalidState);
                    };
                    let call = bound
                        .call(view.arguments.values())
                        .ok_or(Fault::InvalidState)?;
                    jillclimb_builtin::check_call(host, view.budget, self.heap, call)?;
                    pin!(jillclimb_builtin_work::begin(
                        context,
                        view.budget,
                        self.heap,
                        method,
                        call
                    ))
                    .await
                }
                Work::Resume(reply) => {
                    pin!(jillclimb_builtin_work::resume(
                        context,
                        view.budget,
                        self.heap,
                        view.registers,
                        reply.in_frame(view.arguments).ok_or(Fault::InvalidState)?
                    ))
                    .await
                }
            };
            // Finish the argument loan before the stack can grow or
            // publish another call. Keep the parked step borrowed below.
            match step.and_then(|step| ParkedStep::new(&step, view.arguments)) {
                Err(error) => return Err(error),
                Ok(ParkedStep::Run(ref step)) => {
                    return advance_with(host, stack, step, |native, next| {
                        let site = native.call_site()?;
                        native.0 = NativeFrame::Work {
                            site,
                            next: Some(next),
                            prepared,
                        };
                        Ok(())
                    });
                }
                Ok(ParkedStep::Prepare { slots, request }) => {
                    if prepared {
                        pin!(stack.grow(host, slots)).await?;
                    } else {
                        pin!(stack.prepare(host, slots)).await?;
                        prepared = true;
                    }
                    reply = WorkReply::Prepared(request);
                    work = Work::Resume(&reply);
                }
            }
        }
    }
}

enum Work<'a> {
    Begin(jillclimb_builtin_work::Method),
    Resume(&'a WorkReply<ParkedWork>),
}

enum ParkedStep {
    Run(CallStep<ParkedWork>),
    Prepare {
        slots: usize,
        request: jillclimb_builtin_work::Preparation<ParkedWork>,
    },
}

impl ParkedStep {
    fn new<E>(
        step: &WorkStep<'_>,
        slots: jillclimb_frames::ArgumentSlots<'_>,
    ) -> Result<Self, Fault<E>> {
        match *step {
            WorkStep::Run(step) => step
                .try_map_resume(|next| next.park(slots).ok_or(Fault::InvalidState))
                .map(Self::Run),
            WorkStep::Prepare(request) => Ok(Self::Prepare {
                slots: request.slots(),
                request: request.park(slots).ok_or(Fault::InvalidState)?,
            }),
        }
    }
}

/// Native forwarding must preserve the defining `ScriptOrModule` of a
/// replaced caller, including code deliberately detached from any source.
#[derive(Clone, Copy, Debug)]
enum Tail {
    Native,
    Guest(CodeId),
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
        let frame = Activation::Native(Native::called(realm, *target, &self));
        pin!(self.enter(host, stack, &frame, registers, args)).await
    }

    async fn enter<H>(
        self,
        host: &H,
        stack: &mut Stack<'_, H, Activation>,
        frame: &Activation,
        registers: usize,
        args: Arguments<'_>,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: StackHost<Activation>,
    {
        match self {
            Self::Push | Self::DirectJobCall => {
                pin!(stack.push(host, *frame, registers, args)).await
            }
            Self::Replace(..) => pin!(stack.replace(host, *frame, registers, args)).await,
        }
    }
}

pub enum CallArgs<'a> {
    Ready(Arguments<'a>),
    Own(OwnQuery, ObjectId, PropertyKey),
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
            Input::Native(Source::Own(query, target, key)) => {
                return Self::Own(*query, *target, *key);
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

/// Park while the native handler still borrows the argument window
/// that must own its continuation.
async fn park_builtin<'a, E>(
    step: impl Future<Output = Result<CallStep<jillclimb_builtin::Resume<'a>>, Fault<E>>>,
    slots: jillclimb_frames::ArgumentSlots<'a>,
    output: &mut Result<CallStep<jillclimb_builtin::Parked>, Fault<E>>,
) {
    *output = step
        .await
        .and_then(|step| step.try_map_resume(|next| next.park(slots).ok_or(Fault::InvalidState)));
}

fn advance_builtin<H>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    step: &CallStep<jillclimb_builtin::Parked>,
) -> Result<Flow, Fault<H::StackError>>
where
    H: StackHost<Activation>,
{
    advance_with(host, stack, step, |native, next| {
        native.0 = NativeFrame::Builtin(native.call_site()?, Some(next));
        Ok(())
    })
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
    let native = Native::new(NativeOrigin::Instruction(realm, destination));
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
    advance_with(host, stack, step, |native, next| {
        let NativeFrame::Bound(bound) = &mut native.0 else {
            return Err(Fault::InvalidState);
        };
        bound.resume = Some(convert(next));
        Ok(())
    })
}

fn advance_with<H, R>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    step: &CallStep<R>,
    save: impl FnOnce(&mut Native, R) -> Result<(), Fault<H::StackError>>,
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
    save(native, *resume)?;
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
    let destination = native.destination();
    Ok(Flow::completion(destination, done))
}

const fn request<'a, R>(call: Call<'a>, next: Option<(&R, Result<Value, Value>)>) -> Request<'a, R>
where
    R: Copy,
{
    match next {
        Some((state, result)) => Request::Resume(*state, result),
        None => Request::Begin(call),
    }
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
