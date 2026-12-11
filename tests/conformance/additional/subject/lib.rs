//! Public interpreter observations for supplemental upstream tests.
//! This host has no access to test IDs, baselines or verdicts.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jillclimb_fixtures::Fixtures;
use jillclimb_host::{Deadline, conformance_policy, run};
use jillclimb_interpreter::{
    ExecutionError, ExtensionHost, ExtensionId, Host, HostBinding, HostCall, HostResult, Limit,
    ModuleError, Policy, Pristine, Program, Realm, UnhandledRejections, Value, compile, parse,
};

pub use jillclimb_interpreter::{
    Capability, CompileError, CompileOptions, ErrorKind, Fault, Goal, Kind, Node, PatternGrammar,
    RegExpSyntax, Resource, SyntaxCause, SyntaxFeatures, Tree,
};

const WRITE: ExtensionId = ExtensionId::new(0);
const ASSERT: ExtensionId = ExtensionId::new(1);
const DRAIN: ExtensionId = ExtensionId::new(2);
const DETACH: ExtensionId = ExtensionId::new(3);
const CREATE_REALM: ExtensionId = ExtensionId::new(4);
const EVALUATE: ExtensionId = ExtensionId::new(5);
const CHILD: jillclimb_interpreter::RealmSetup = jillclimb_interpreter::RealmSetup::new(
    None,
    &[(
        "$evalScript",
        HostBinding::Function {
            arity: 1,
            service: EVALUATE,
        },
    )],
);
const MAX_OUTPUT_UNITS: usize = 1 << 20;

// Convert each argument in the guest, including observable object coercions.
// Some shells emit a complete line and others publish each argument.
const PRINTER: &str = r#"
(function (send, streaming) {
    return function print() {
        var line = "";
        for (var i = 0; i < arguments.length; i++) {
            var value = arguments[i];
            var text = typeof value === "string" ? value : `${value}`;
            if (i !== 0) text = " " + text;
            if (streaming) send(text, false);
            else line = i === 0 ? text : line + text;
        }
        send(line, true);
    };
})"#;

/// Immutable, verified code can be reused across fresh sessions.
pub type Code = Program<Vec<u8>>;

/// Share only pristine intrinsics between sessions.
pub struct Subject {
    legacy_json: bool,
    compilation_depth: Option<usize>,
    policy: Policy,
    timeout: Duration,
    template: Pristine<Services>,
}

impl Subject {
    /// Use the same permissive policy as the original upstream suites.
    pub fn new() -> Result<Self, Error> {
        Self::initialize(conformance_policy())
    }

    /// Duktape's shell uses finite nesting and HTML-safe line separators.
    pub fn with_legacy_json() -> Result<Self, Error> {
        let mut subject = Self::new()?;
        subject.legacy_json = true;
        Ok(subject)
    }

    /// Admit dynamically compiled programs up to the given grammar depth.
    pub fn with_compilation_depth(depth: usize) -> Result<Self, Error> {
        let mut subject = Self::new()?;
        subject.compilation_depth = Some(depth);
        Ok(subject)
    }

    /// Hosts without ECMA-402 use decimal numeric locale strings.
    pub fn without_intl() -> Result<Self, Error> {
        let policy = conformance_policy();
        let template = run(Pristine::without_intl(&Services::default(), &policy))?;
        Ok(Self::with_template(policy, template))
    }

    /// Retain finite defaults and set the fuel ceiling for first-party controls.
    pub fn with_fuel(fuel: usize) -> Result<Self, Error> {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        Self::initialize(policy)
    }

    /// Select a finite parser budget for a quota test without restricting
    /// the inputs of the public conformance suites.
    pub fn with_parse_work(work: usize) -> Result<Self, Error> {
        let mut policy = conformance_policy();
        policy.set(Resource::ParseWork, Limit::Finite(work));
        Self::initialize(policy)
    }

    /// Shorten every request's deadline for first-party timeout controls.
    pub fn with_timeout(timeout: Duration) -> Result<Self, Error> {
        let mut subject = Self::new()?;
        subject.timeout = timeout.min(Deadline::TIMEOUT);
        Ok(subject)
    }

    fn initialize(policy: Policy) -> Result<Self, Error> {
        let template = run(Pristine::new(&Services::default(), &policy))?;
        Ok(Self::with_template(policy, template))
    }

    fn with_template(policy: Policy, template: Pristine<Services>) -> Self {
        Self {
            policy,
            legacy_json: false,
            compilation_depth: None,
            timeout: Deadline::TIMEOUT,
            template,
        }
    }

    pub fn parse(&self, source: &str, options: CompileOptions) -> Result<Tree<Vec<Node>>, Error> {
        supervise(Deadline::new(self.timeout), |host| {
            Ok(run(parse(host, source, options, &self.policy))?)
        })
    }

    pub fn parse_with_features(
        &self,
        source: &str,
        options: CompileOptions,
        features: SyntaxFeatures,
    ) -> Result<Tree<Vec<Node>>, Error> {
        supervise(Deadline::new(self.timeout), |host| {
            Ok(run(jillclimb_interpreter::parse_with_features(
                host,
                source,
                options,
                features,
                &self.policy,
            ))?)
        })
    }

    pub fn compile(&self, source: &str, options: CompileOptions) -> Result<Code, Error> {
        supervise(Deadline::new(self.timeout), |host| {
            Ok(run(compile(host, source, options, &self.policy))?)
        })
    }

    pub fn script(&self, source: &str) -> Result<Observed, Error> {
        self.run(Grants::default(), |session| session.script(source))
            .result
    }

    /// Execute one case or bounded sequence. At the final checkpoint, check
    /// native Promise rejections and runnable jobs.
    /// Neither check runs jobs. Preserve the transcript even after an abort.
    pub fn run<T>(
        &self,
        grants: Grants,
        action: impl FnOnce(&Session<'_>) -> Result<T, Error>,
    ) -> Run<T> {
        let deadline = Deadline::new(self.timeout);
        let services = Services {
            legacy_json: self.legacy_json,
            compilation_depth: self.compilation_depth,
            deadline,
            grants,
            call_limit: OnceLock::new(),
            realm_factory: OnceLock::new(),
            cancelled: std::sync::atomic::AtomicBool::new(false),
            capture: Mutex::default(),
        };
        let session = Session {
            subject: self,
            services: &services,
            deadline,
            scope: Arc::new(()),
            realm: Realm::from_template(&services, &self.policy, &self.template),
        };
        let result = if grants.print {
            session.install_print(false).and_then(|()| action(&session))
        } else {
            action(&session)
        };
        // An interrupted realm may be retired. Do not turn its timeout into
        // an inspection fault, even if the action swallowed cancellation.
        let prior = result.as_ref().err();
        let checked =
            check_deadline(deadline, prior).and_then(|()| session.check_completion(prior));
        let mut result = if let Err(Error::ModuleRejection(root)) = result {
            Err(Error::Throw(root.kind, root.value))
        } else {
            result
        };
        drop(session);
        let capture = match services.capture.into_inner() {
            Ok(capture) => capture,
            Err(poisoned) => Capture {
                fault: Some(Error::Setup("capture poisoned".into())),
                ..poisoned.into_inner()
            },
        };
        // Include the final scan in the same deadline.
        let checked =
            check_deadline(deadline, checked.as_ref().err().or(result.as_ref().err())).and(checked);
        let mut withheld = None;
        if let Some(error) = capture.fault {
            result = Err(error);
        } else if let Err(error) = checked {
            withheld = Some(result);
            result = Err(error);
        }
        Run {
            result,
            withheld,
            output: capture.units,
            assertions: capture.assertions,
        }
    }
}

/// Opt in only to services required by the selected script.
#[derive(Clone, Copy, Default)]
pub struct Grants {
    pub eval: bool,
    pub print: bool,
}

/// A synchronous request on an isolated realm. Extension futures complete
/// immediately. Object IDs may be used only inside the originating session.
pub struct Session<'a> {
    subject: &'a Subject,
    services: &'a Services,
    deadline: Deadline,
    scope: Arc<()>,
    realm: Realm<'a, Services>,
}

impl Session<'_> {
    /// Keep the compiler's diagnostic and the session's original deadline.
    pub fn compile_detailed(
        &self,
        source: &str,
        options: CompileOptions,
    ) -> Result<Code, CompileError<TryReserveError>> {
        run(compile(
            &self.deadline,
            source,
            options,
            &self.subject.policy,
        ))
    }

    pub fn script(&self, source: &str) -> Result<Observed, Error> {
        self.execute(&self.compile_detailed(source, CompileOptions::default())?)
    }

    pub fn execute(&self, code: &Code) -> Result<Observed, Error> {
        let value = self.outcome(run(self.realm.execute(code)))?;
        self.observe(value)
    }

    /// A closed module graph. Fixture names must equal literal import
    /// specifiers of the form `./basename`. Root is `./root.mjs`.
    /// No filesystem access, path normalization, attributes or dynamic loading.
    /// Async graphs drain ready jobs and must settle. Propagate
    /// [`Error::ModuleRejection`] through the action so [`Subject::run`]
    /// can check its identity and return the original guest exception.
    pub fn module(&self, source: &str, fixtures: &[(&str, &str)]) -> Result<Observed, Error> {
        let options = CompileOptions {
            goal: Goal::Module,
            strict: true,
        };
        let mut loader = Fixtures::new("root.mjs")
            .map_err(|e| Error::Setup(e.to_string()))?
            .with_deadline(self.deadline);
        for &(specifier, text) in fixtures {
            let Some(name) = specifier.strip_prefix("./") else {
                return Err(Error::Setup("expected ./basename".into()));
            };
            loader
                .add(name, text.as_bytes())
                .map_err(|e| Error::Setup(e.to_string()))?;
        }
        let root = self.compile_detailed(source, options)?;
        let value = match loader.execute(&self.realm, root, &self.subject.policy) {
            Ok(Value::Object(promise)) => {
                self.jobs()?;
                let settlement = self.outcome(self.realm.promise_result(promise));
                if let Err(Error::Throw(kind, value)) = settlement {
                    return Err(Error::ModuleRejection(ModuleRejection {
                        promise: self.object(promise),
                        kind,
                        value,
                    }));
                }
                settlement?.ok_or(Error::PendingModule)?
            }
            Ok(value) => value,
            Err(ModuleError::Link(kind)) => return Err(Error::Link(kind)),
            Err(ModuleError::Execution(error)) => return Err(self.error(error)),
        };
        match value {
            Value::Undefined => Ok(Observed::Undefined),
            _ => Err(Error::Fault(Fault::InvalidState)),
        }
    }

    /// Call a guest function in this session with exact binary64 inputs.
    pub fn call(&self, callee: &ObjectId, args: &[f64]) -> Result<Observed, Error> {
        let values: Vec<_> = args.iter().copied().map(Value::Number).collect();
        self.invoke(callee, &values)
    }

    /// Access an object's guest-visible properties via a guest function.
    /// The caller must account for possible effects, including throws.
    pub fn call_object(&self, callee: &ObjectId, argument: &ObjectId) -> Result<Observed, Error> {
        self.invoke(callee, &[Value::Object(self.local(argument)?)])
    }

    fn invoke(&self, callee: &ObjectId, values: &[Value]) -> Result<Observed, Error> {
        let callee = self.local(callee)?;
        // A batch must be able to identify the exact interrupted call.
        supervise(self.deadline, |_| {
            let value = self.outcome(run(self.realm.call(callee, Value::Undefined, values)))?;
            self.observe(value)
        })
    }

    /// Drain jobs in FIFO order under the existing realm budget.
    pub fn jobs(&self) -> Result<(), Error> {
        while self.outcome(run(self.realm.run_next_job()))? {}
        Ok(())
    }

    /// Install a host assertion that accepts exactly one boolean true.
    /// Failure bypasses guest catch blocks, including nested handlers.
    pub fn install_assert(&self) -> Result<(), Error> {
        let binding = HostBinding::Function {
            arity: 1,
            service: ASSERT,
        };
        self.outcome(run(self.realm.install(None, "assert", binding)))?;
        Ok(())
    }

    /// Grant only the local queue and detachable buffers. This installs
    /// no timer, agent or loader for guest-requested checkpoints.
    pub fn install_iterator_shell(&self) -> Result<(), Error> {
        for (name, arity, service) in [
            ("runQueuedPromiseJobs", 0, DRAIN),
            ("detachArrayBuffer", 1, DETACH),
        ] {
            self.outcome(run(self.realm.install(
                None,
                name,
                HostBinding::Function { arity, service },
            )))?;
        }
        Ok(())
    }

    /// Grant a fresh global and intrinsics for scripts on this agent.
    /// The returned global can run source. It cannot read any files.
    pub fn install_realm_factory(&self) -> Result<(), Error> {
        if !self.services.grants.eval {
            return Err(Error::Setup(
                "realm factory requires script compilation".into(),
            ));
        }
        self.services
            .realm_factory
            .set(())
            .map_err(|()| Error::Setup("duplicate realm factory".into()))?;
        self.outcome(run(self.realm.install(
            None,
            "$newRealm",
            HostBinding::Function {
                arity: 0,
                service: CREATE_REALM,
            },
        )))?;
        Ok(())
    }

    /// Select a host stack bound and an optional local error prototype.
    /// The grant is immutable and cannot borrow another session's handle.
    pub fn limit_calls(&self, depth: usize, prototype: Option<&ObjectId>) -> Result<(), Error> {
        let prototype = prototype.map(|id| self.local(id)).transpose()?;
        self.services
            .call_limit
            .set(jillclimb_interpreter::CallLimit { depth, prototype })
            .map_err(|_| Error::Setup("duplicate call limit".into()))
    }

    /// Opt into a shell that publishes each argument immediately, even
    /// when converting a later argument throws. Use with `Grants.print`
    /// disabled. The two print bindings cannot overwrite one another.
    pub fn install_streaming_print(&self) -> Result<(), Error> {
        self.install_print(true)
    }

    fn install_print(&self, streaming: bool) -> Result<(), Error> {
        let binding = HostBinding::Function {
            arity: 1,
            service: WRITE,
        };
        self.outcome(run(self.realm.install(None, "print", binding)))?;
        match self.script(&format!("print = {PRINTER}(print, {streaming});")) {
            Ok(Observed::Object(_)) => Ok(()),
            Ok(_) => Err(Error::Setup("missing print wrapper".into())),
            Err(error @ (Error::Syntax(_) | Error::Throw(_, _))) => {
                Err(Error::Setup(format!("print setup: {error}")))
            }
            Err(error) => Err(error),
        }
    }

    // Only a rejection that supplied the reported exception can be exempt.
    // Comparing reasons would allow a second Promise to reject unnoticed.
    fn check_completion(&self, error: Option<&Error>) -> Result<(), Error> {
        let detached = match error {
            Some(Error::ModuleRejection(root)) => {
                let promise = self.local(&root.promise)?;
                match self.realm.unhandled_rejections().map_err(inspect_error)? {
                    UnhandledRejections::None => false,
                    UnhandledRejections::One(id) => id != promise,
                    UnhandledRejections::Multiple => true,
                }
            }
            None | Some(Error::Throw(..) | Error::Syntax(_) | Error::Link(_)) => self
                .realm
                .has_unhandled_rejection()
                .map_err(inspect_error)?,
            // Aborted realms can no longer answer. Keep the original cause.
            Some(
                Error::PendingModule
                | Error::UnhandledRejection
                | Error::ReadyJob
                | Error::Unsupported
                | Error::Denied(_)
                | Error::Quota(_)
                | Error::OutputLimit
                | Error::Assertion
                | Error::Timeout
                | Error::Fault(_)
                | Error::Setup(_),
            ) => return Ok(()),
        };
        if detached {
            return Err(Error::UnhandledRejection);
        }
        // A callback that has yet to run can still fail an assertion.
        if self.realm.has_ready_job().map_err(inspect_error)? {
            return Err(Error::ReadyJob);
        }
        Ok(())
    }

    fn observe(&self, value: Value) -> Result<Observed, Error> {
        Ok(match value {
            Value::Undefined => Observed::Undefined,
            Value::Null => Observed::Null,
            Value::Boolean(b) => Observed::Boolean(b),
            Value::Number(n) => Observed::Number(n),
            Value::String(id) => Observed::String(
                self.realm
                    .with_string(id, <[u16]>::to_vec)
                    .map_err(inspect_error)?,
            ),
            Value::BigInt(id) => self
                .realm
                .with_bigint(id, |negative, words| Observed::BigInt {
                    negative,
                    words: words.to_vec(),
                })
                .map_err(inspect_error)?,
            Value::Object(id) => Observed::Object(self.object(id)),
            Value::Symbol(_) => Observed::Symbol,
        })
    }

    fn object(&self, id: jillclimb_interpreter::ObjectId) -> ObjectId {
        ObjectId {
            id,
            scope: Arc::clone(&self.scope),
        }
    }

    fn local(&self, object: &ObjectId) -> Result<jillclimb_interpreter::ObjectId, Error> {
        if Arc::ptr_eq(&object.scope, &self.scope) {
            Ok(object.id)
        } else {
            Err(Error::Setup("object from a different session".into()))
        }
    }

    fn outcome<T>(&self, result: Result<T, ExecutionError<TryReserveError>>) -> Result<T, Error> {
        result.map_err(|error| self.error(error))
    }

    fn error(&self, error: ExecutionError<TryReserveError>) -> Error {
        let ExecutionError::Exception(value) = error else {
            return inspect_error(error);
        };
        let kind = match self.realm.error_kind(value) {
            Ok(kind) => kind,
            Err(error) => return inspect_error(error),
        };
        match self.observe(value) {
            Ok(observed) => Error::Throw(kind, observed),
            Err(error) => error,
        }
    }
}

#[derive(Debug)]
pub struct Run<T> {
    pub result: Result<T, Error>,
    withheld: Option<Result<T, Error>>,
    /// Exact UTF-16 code units with a newline after each completed print.
    pub output: Vec<u16>,
    pub assertions: usize,
}

impl<T> Run<T> {
    /// Original action result for audit when the final check denied credit.
    /// Only [`Run::result`] may be used to evaluate an expectation.
    pub fn withheld(&self) -> Option<&Result<T, Error>> {
        self.withheld.as_ref()
    }
}

/// An object is a session-local handle and a symbol conveys only its type.
/// Never compare those as primitives. Numbers retain both zeros and NaNs.
#[derive(Clone, Debug)]
pub enum Observed {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(Vec<u16>),
    BigInt { negative: bool, words: Vec<u32> },
    Object(ObjectId),
    Symbol,
}

/// Retain only the session identity, never its heap or authority.
#[derive(Clone, Debug)]
pub struct ObjectId {
    id: jillclimb_interpreter::ObjectId,
    scope: Arc<()>,
}

/// The exact evaluation Promise whose settled rejection supplied a throw.
/// The session alone can issue this proof. Propagation consumes it.
pub struct ModuleRejection {
    promise: ObjectId,
    kind: Option<ErrorKind>,
    value: Observed,
}

impl ModuleRejection {
    pub fn kind(&self) -> Option<ErrorKind> {
        self.kind
    }

    /// Inspect the reason while still able to forward the original proof.
    pub fn value(&self) -> &Observed {
        &self.value
    }
}

impl fmt::Debug for ModuleRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleRejection").finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum Error {
    Syntax(usize),
    Link(ErrorKind),
    PendingModule,
    ModuleRejection(ModuleRejection),
    UnhandledRejection,
    ReadyJob,
    Throw(Option<ErrorKind>, Observed),
    Unsupported,
    Denied(Capability),
    Quota(Resource),
    OutputLimit,
    Assertion,
    /// This request exceeded the test host's wall-clock deadline.
    Timeout,
    Fault(Fault<TryReserveError>),
    Setup(String),
}

impl From<CompileError<TryReserveError>> for Error {
    fn from(error: CompileError<TryReserveError>) -> Self {
        match error {
            CompileError::Syntax { offset, .. } => Self::Syntax(offset),
            CompileError::Fault(fault) => fault.into(),
        }
    }
}

impl From<Fault<TryReserveError>> for Error {
    fn from(fault: Fault<TryReserveError>) -> Self {
        match fault {
            Fault::Unsupported => Self::Unsupported,
            Fault::MissingCapability(capability) => Self::Denied(capability),
            Fault::Exhausted(resource) => Self::Quota(resource),
            Fault::Host(_)
            | Fault::Bytecode(_)
            | Fault::SharedBinding(_)
            | Fault::Cancelled
            | Fault::Capacity
            | Fault::Overflow
            | Fault::InvalidState => Self::Fault(fault),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(offset) => write!(f, "syntax error at byte {offset}"),
            Self::Link(kind) => write!(f, "link {kind}"),
            Self::PendingModule => f.write_str("missing module completion"),
            Self::ModuleRejection(_) => f.write_str("rejected module evaluation"),
            Self::UnhandledRejection => f.write_str("unhandled promise rejection"),
            Self::ReadyJob => f.write_str("unexecuted ready job"),
            Self::Throw(Some(kind), _) => write!(f, "throw {kind}"),
            Self::Throw(None, _) => f.write_str("unbranded guest throw"),
            Self::Unsupported => f.write_str("unsupported operation"),
            Self::Denied(capability) => write!(f, "denied {capability:?}"),
            Self::Quota(resource) => write!(f, "exhausted {resource:?}"),
            Self::Assertion => f.write_str("host assertion failed"),
            Self::OutputLimit => f.write_str("print transcript limit"),
            Self::Timeout => f.write_str("timeout"),
            Self::Fault(fault) => fault.fmt(f),
            Self::Setup(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Fault(error) = self {
            Some(error)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Services {
    compilation_depth: Option<usize>,
    call_limit: OnceLock<jillclimb_interpreter::CallLimit>,
    realm_factory: OnceLock<()>,
    legacy_json: bool,
    deadline: Deadline,
    grants: Grants,
    capture: Mutex<Capture>,
    cancelled: std::sync::atomic::AtomicBool,
}

impl jillclimb_interpreter::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.grants.eval)
    }

    fn compilation_depth_limit(&self) -> Option<usize> {
        self.compilation_depth
    }
}

impl jillclimb_interpreter::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(self.realm_factory.get().is_some())
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.deadline.cancelled() || self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Record why the external suite stops the task instead of supplying
    /// another grant. Only explicit first-party tests limit CPU credit.
    fn refill(
        &self,
        request: jillclimb_interpreter::Request,
    ) -> impl Future<Output = Result<std::num::NonZeroUsize, jillclimb_interpreter::PumpError>> + Send
    {
        self.capture
            .lock()
            .unwrap()
            .fault
            .get_or_insert(Error::Quota(request.resource));
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        std::future::pending()
    }
}

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if self.realm_factory.get().is_some() {
            if service == CREATE_REALM {
                return Ok(Some(HostResult::CreateRealm(&CHILD)));
            }
            if service == EVALUATE {
                return Ok(Some(match call.arguments().first() {
                    Some(Value::String(source)) => HostResult::EvaluateScript(*source),
                    _ => HostResult::Error(ErrorKind::Type),
                }));
            }
        }
        if service == DRAIN {
            return Ok(Some(HostResult::RunPromiseJobs));
        }
        if service == DETACH {
            return Ok(Some(HostResult::DetachArrayBuffer {
                buffer: call
                    .arguments()
                    .first()
                    .copied()
                    .unwrap_or(Value::Undefined),
                key: call.arguments().get(1).copied(),
            }));
        }
        if service == ASSERT {
            let valid = matches!(call.arguments(), [Value::Boolean(true)]);
            let Ok(mut capture) = self.capture.lock() else {
                return Ok(None); // The final capture reports poisoning as a setup failure.
            };
            if !valid {
                capture.fault = Some(Error::Assertion);
                return Ok(None);
            }
            capture.assertions += 1;
            return Ok(Some(HostResult::Return(Value::Boolean(true))));
        }
        if service != WRITE {
            return Ok(None);
        }
        let [Value::String(id), Value::Boolean(newline)] = call.arguments() else {
            return Ok(None);
        };
        let result = call.string(*id);
        let Ok(mut capture) = self.capture.lock() else {
            return Ok(None); // The final capture reports poisoning as a setup failure.
        };
        match result {
            Err(fault) => capture.fault = Some(fault.into()),
            Ok(units)
                if units.len() + usize::from(*newline) > MAX_OUTPUT_UNITS - capture.units.len() =>
            {
                capture.fault = Some(Error::OutputLimit);
            }
            Ok(units) => {
                capture
                    .units
                    .try_reserve(units.len() + usize::from(*newline))?;
                capture.units.extend_from_slice(units);
                if *newline {
                    capture.units.push(u16::from(b'\n'));
                }
                return Ok(Some(HostResult::Return(Value::Undefined)));
            }
        }
        Ok(None)
    }
}

// The shell can address a 32-bit bit index inside an arithmetic result.
// Scratch and retained storage still use the ordinary host allocator.
impl jillclimb_interpreter::BigIntHost for Services {
    const MAX_RESULT_LIMBS: usize = 1 << 27;
    jillclimb_host::implement_storage!(BigIntBuffer, bigint_buffer, u32);
}

impl jillclimb_interpreter::JsonHost for Services {
    fn max_json_depth(&self) -> usize {
        if self.legacy_json { 1024 } else { usize::MAX }
    }

    fn json_quoting(&self) -> jillclimb_interpreter::JsonQuoting {
        if self.legacy_json {
            jillclimb_interpreter::JsonQuoting::Legacy
        } else {
            jillclimb_interpreter::JsonQuoting::Standard
        }
    }

    jillclimb_host::implement_storage!(JsonBuffer, json_buffer, jillclimb_interpreter::JsonRecord);
}

impl<C: Copy + Send> jillclimb_interpreter::StackHost<C> for Services {
    type Callers = Self;

    fn frame_provider(&self) -> &Self::Callers {
        self
    }

    fn call_limit(&self) -> Option<jillclimb_interpreter::CallLimit> {
        self.call_limit.get().copied()
    }
}

jillclimb_host::implement_storage!(Services; scripts, realms, bigints, json, callers);

#[derive(Default)]
struct Capture {
    assertions: usize,
    units: Vec<u16>,
    fault: Option<Error>,
}

/// Supervise a direct-library observation, including its final outcome.
pub fn supervise<T>(
    deadline: Deadline,
    action: impl FnOnce(&Deadline) -> Result<T, Error>,
) -> Result<T, Error> {
    let result = action(&deadline);
    check_deadline(deadline, result.as_ref().err())?;
    result
}

// Disallow a late success or matching negative. Preserve independent
// infrastructure, quota and assertion failures, and unrelated cancellation.
fn check_deadline(deadline: Deadline, error: Option<&Error>) -> Result<(), Error> {
    if matches!(
        error,
        None | Some(
            Error::Syntax(_)
                | Error::Link(_)
                | Error::ModuleRejection(_)
                | Error::Throw(..)
                | Error::Fault(Fault::Cancelled)
        )
    ) && deadline.expired()
    {
        return Err(Error::Timeout);
    }
    Ok(())
}

fn inspect_error(error: ExecutionError<TryReserveError>) -> Error {
    match error {
        ExecutionError::Fault(fault) => fault.into(),
        ExecutionError::Busy => Error::Setup("unexpected realm reentry".into()),
        ExecutionError::Exception(_) => Error::Setup("inspection threw".into()),
    }
}
