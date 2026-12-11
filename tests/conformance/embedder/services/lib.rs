//! Deterministic, per-request capabilities for the conformance host.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use jillclimb_agents::{Agent, ElapsedClock, Task};
use jillclimb_host::Deadline;
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, ObjectId, OwnValue, Policy, Realm, RealmSetup, SharedId,
    SharedMemory, Timeout, Value, compile,
};

pub use jillclimb_agents::{AgentError, AgentGrant};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        jillclimb_host::implement_storage!(BufferBytes, buffer_bytes, $element);

        fn can_suspend(&self) -> bool {
            self.agent.as_ref().is_some_and(Agent::can_block)
        }

        fn wake_waiters(&self) {
            if let Some(agent) = &self.agent {
                agent.wake();
            }
        }

        async fn suspend(
            &self,
            signal: jillclimb_interpreter::WaitSignal<'_>,
            deadline: Option<i64>,
        ) -> Result<Option<()>, Self::Error> {
            let Some(agent) = &self.agent else {
                return Ok(None);
            };
            Ok(pin!(agent.suspend(signal, deadline)).await)
        }

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            self.agent.as_ref()?.shared_memory(key)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const PRINT: ExtensionId = ExtensionId::new(0);
const UNAVAILABLE: ExtensionId = ExtensionId::new(1);
const HTML_DDA: ExtensionId = ExtensionId::new(2);
const EVALUATE: ExtensionId = ExtensionId::new(3);
const DETACH: ExtensionId = ExtensionId::new(4);
const GC: ExtensionId = ExtensionId::new(5);
const CREATE_REALM: ExtensionId = ExtensionId::new(6);
const TIMEOUT: ExtensionId = ExtensionId::new(7);
const SHARE: ExtensionId = ExtensionId::new(8);

const GLOBALS: &[(&str, HostBinding)] = &[("print", function(1, PRINT))];
const GROUP: &[(&str, HostBinding)] = &[
    ("global", HostBinding::Global),
    ("AbstractModuleSource", HostBinding::AbstractModuleSource),
    ("IsHTMLDDA", HostBinding::HtmlDda { service: HTML_DDA }),
    ("createRealm", function(0, CREATE_REALM)),
    ("detachArrayBuffer", function(1, DETACH)),
    ("evalScript", function(1, EVALUATE)),
    ("gc", function(0, GC)),
];
// Requests without an agent grant cannot initiate external work.
const AGENT: &[(&str, HostBinding)] = &[
    ("start", function(1, UNAVAILABLE)),
    ("broadcast", function(2, UNAVAILABLE)),
    ("getReport", function(0, UNAVAILABLE)),
    ("sleep", function(1, UNAVAILABLE)),
    ("monotonicNow", function(0, UNAVAILABLE)),
];
const CHILD: RealmSetup = RealmSetup::new(Some("$262"), GROUP)
    .with_globals(GLOBALS)
    .with_children(&[("agent", AGENT)]);

/// Optional shell capabilities are local to a single request. Ordinary
/// subjects and their child realms never receive the native entry points.
pub enum ShellGrant {
    LimitedStack,
    Timeout,
    Share,
}

impl ShellGrant {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        match bytes {
            b"limited-stack" => Some(Self::LimitedStack),
            b"timeout" => Some(Self::Timeout),
            b"share" => Some(Self::Share),
            _ => None,
        }
    }
}

/// All realms of a request share these services. Each request starts
/// with fresh state and no authority to create secondary realms.
#[derive(Default)]
pub struct Services<'a, 'b> {
    deadline: Deadline,
    guest_timeout: OnceLock<Mutex<(f64, Deadline)>>,
    limited_stack: AtomicBool,
    agent: Option<Agent<'a, 'b>>,
    signal: Mutex<Signal>,
    fault: Mutex<Option<Fault<TryReserveError>>>,
    clock: TimeSource,
    random: SplitMix64,
    secondary_realms: AtomicBool,
    cancelled: AtomicBool,
    module_requests: jillclimb_host::Imports,
}

impl<'a, 'b> Services<'a, 'b> {
    pub fn new(deadline: Deadline) -> Self {
        Self {
            deadline,
            ..Self::default()
        }
    }

    /// Start the deterministic clock at the fixture's reference time.
    pub fn with_clock(millis: i64) -> Self {
        Self {
            clock: TimeSource {
                counter: AtomicI64::new(millis),
                ..TimeSource::default()
            },
            ..Self::default()
        }
    }

    /// A guest timeout can only shorten the host request deadline.
    ///
    /// # Panics
    /// Panics if a test host thread poisoned the timer lock.
    pub fn deadline(&self) -> Deadline {
        match self.guest_timeout.get() {
            None => self.deadline,
            Some(timer) => {
                let (_, guest) = *timer.lock().unwrap();
                if guest.remaining() < self.deadline.remaining() {
                    guest
                } else {
                    self.deadline
                }
            }
        }
    }

    fn clustered(agent: Agent<'a, 'b>, deadline: Deadline) -> Self {
        Self {
            clock: TimeSource {
                elapsed: Some(agent.clock()),
                ..TimeSource::default()
            },
            agent: Some(agent),
            ..Self::new(deadline)
        }
    }

    /// The ordinary embedding promises immediate responses. Explicit agent
    /// services may suspend, so the owning thread drives its own futures.
    fn drive<T>(
        &self,
        future: Pin<&mut impl Future<Output = Result<T, ExecutionError<TryReserveError>>>>,
    ) -> Result<T, ExecutionError<TryReserveError>> {
        match &self.agent {
            Some(agent) => agent.drive(future),
            None => jillclimb_host::run(future),
        }
    }

    /// Pin the large guest future once in a dedicated frame. Several
    /// callers also retain compiler state or the entire owning realm.
    pub fn execute(
        &self,
        realm: &Realm<'_, Self>,
        program: &jillclimb_interpreter::Program<Vec<u8>>,
    ) -> Result<Value, ExecutionError<TryReserveError>> {
        self.drive(pin!(realm.execute(program)))
    }

    pub fn drain(&self, realm: &Realm<'_, Self>) -> Result<(), ExecutionError<TryReserveError>> {
        while self.drive(pin!(self.ready_jobs(realm)))? {
            // No runnable work in this dedicated executor. A notification
            // unparks it; periodic polls service deadlines and cancellation.
            std::thread::park_timeout(Duration::from_millis(1));
        }
        Ok(())
    }

    /// Use one pinned future for the three alternative guest operations.
    /// Return true only if pending work still needs a wake or timer.
    async fn ready_jobs(
        &self,
        realm: &Realm<'_, Self>,
    ) -> Result<bool, ExecutionError<TryReserveError>> {
        loop {
            while pin!(realm.run_next_job()).await? {}
            let Some(agent) = &self.agent else {
                return Ok(false);
            };
            let atomic = pin!(realm.poll_timeout()).await?;
            if atomic == Timeout::Fired {
                continue;
            }
            match agent.task()? {
                Task::Ready(callback) => {
                    pin!(realm.call(callback, Value::Undefined, &[])).await?;
                }
                Task::Idle => return Ok(atomic != Timeout::Idle),
                Task::Pending => return Ok(true),
            }
        }
    }

    fn agent_realm(&self, policy: &Policy) -> Result<(Realm<'_, Self>, Entry), AgentError> {
        let agent = self.agent.as_ref().ok_or(AgentError::Protocol)?;
        let mut realm = Realm::new(self, policy);
        realm
            .join_wait_queue(agent.queue())
            .map_err(|error| match error.reason() {
                Ok(reason) => AgentError::Fault(Fault::SharedBinding(reason)),
                Err(fault) => AgentError::Fault(fault.widen()),
            })?;
        let global =
            jillclimb_host::run(pin!(self.install(&realm))).map_err(AgentError::Execution)?;
        let entry = if let Some((source, _)) = agent.setup() {
            let code =
                jillclimb_host::run(compile(self, source, CompileOptions::default(), policy))
                    .map_err(AgentError::Compilation)?;
            match self.execute(&realm, &code).map_err(AgentError::Execution)? {
                Value::Undefined => Entry::Parent(global),
                Value::Object(observer) => Entry::Worker(observer),
                _ => return Err(AgentError::Protocol),
            }
        } else {
            Entry::Parent(global)
        };
        Ok((realm, entry))
    }

    fn finish_worker(
        &self,
        realm: &Realm<'_, Self>,
        observer: ObjectId,
        result: Value,
    ) -> Result<(), AgentError> {
        self.drive(pin!(realm.call(observer, Value::Undefined, &[result])))
            .map_err(AgentError::Execution)?;
        self.drain(realm).map_err(AgentError::Execution)?;
        if let Some(error) = self.take_fault() {
            return Err(AgentError::Fault(error));
        }
        if self.signal() == Signal::Failed {
            return Err(AgentError::Rejected);
        }
        // A detached promise can reject without contributing to the
        // script or callback result. Wait for queued handlers first.
        if realm
            .has_unhandled_rejection()
            .map_err(AgentError::Execution)?
        {
            return Err(AgentError::UnhandledRejection);
        }
        Ok(())
    }

    /// Install the Test262 globals before evaluating any harness scripts.
    /// Secondary realms receive the same API but no harness globals.
    pub async fn install(
        &self,
        realm: &Realm<'_, Self>,
    ) -> Result<ObjectId, ExecutionError<TryReserveError>> {
        for &(name, binding) in GLOBALS {
            pin!(realm.install(None, name, binding)).await?;
        }
        let object = pin!(realm.install(None, "$262", HostBinding::Object)).await?;
        let mut global = None;
        for &(name, binding) in GROUP {
            let id = pin!(realm.install(Some(object), name, binding)).await?;
            if matches!(binding, HostBinding::Global) {
                global = Some(id.id());
            }
        }
        let agent = pin!(realm.install(Some(object), "agent", HostBinding::Object)).await?;
        if let Some((_, bindings)) = self.agent.as_ref().and_then(Agent::setup) {
            for (name, arity, service) in bindings {
                pin!(realm.install(Some(agent), name, function(arity, service))).await?;
            }
        } else {
            for &(name, binding) in AGENT {
                pin!(realm.install(Some(agent), name, binding)).await?;
            }
        }
        let global = global.ok_or(ExecutionError::Fault(Fault::InvalidState))?;
        self.secondary_realms.store(true, Ordering::Release);
        Ok(global)
    }

    pub async fn install_shell(
        &self,
        realm: &Realm<'_, Self>,
        grant: ShellGrant,
    ) -> Result<(), ExecutionError<TryReserveError>> {
        let (name, binding) = match grant {
            ShellGrant::LimitedStack => {
                self.limited_stack.store(true, Ordering::Release);
                return Ok(());
            }
            ShellGrant::Timeout => ("$guestTimeout", function(1, TIMEOUT)),
            ShellGrant::Share => ("$share", function(2, SHARE)),
        };
        pin!(realm.install(None, name, binding)).await?;
        Ok(())
    }

    fn timeout(&self, arguments: &[Value]) -> HostResult {
        let timer = self
            .guest_timeout
            .get_or_init(|| Mutex::new((-1.0, self.deadline)));
        let mut timer = timer.lock().unwrap();
        match arguments {
            [] => HostResult::Return(Value::Number(timer.0)),
            [Value::Number(seconds)] if seconds.is_finite() => {
                if *seconds < 0.0 {
                    *timer = (-1.0, self.deadline);
                } else {
                    let Ok(timeout) = Duration::try_from_secs_f64(*seconds) else {
                        return HostResult::Error(ErrorKind::Range);
                    };
                    *timer = (
                        *seconds,
                        Deadline::new(timeout.min(self.deadline.remaining())),
                    );
                }
                HostResult::Return(Value::Undefined)
            }
            _ => HostResult::Error(ErrorKind::Type),
        }
    }

    /// Allow requests after harness setup. Each load still requires a
    /// separate grant from this subject's in-memory fixture registry.
    pub fn enable_module_requests(&self) {
        self.module_requests.set(true);
    }

    /// Completion state for this request, including duplicate signals.
    ///
    /// # Panics
    /// Panics if a test host thread poisoned the completion lock.
    pub fn signal(&self) -> Signal {
        *self.signal.lock().unwrap()
    }

    /// Remove any fault observed by the print service.
    ///
    /// # Panics
    /// Panics if a test host thread poisoned the fault lock.
    pub fn take_fault(&self) -> Option<Fault<TryReserveError>> {
        self.fault.lock().unwrap().take()
    }

    fn observe(&self, units: &[u16]) {
        let failure = "Test262:AsyncTestFailure:";
        if units
            .iter()
            .copied()
            .eq("Test262:AsyncTestComplete".encode_utf16())
        {
            let mut signal = self.signal.lock().unwrap();
            *signal = match *signal {
                Signal::Pending => Signal::Complete,
                Signal::Complete | Signal::Failed => Signal::Failed,
            };
        } else if units
            .iter()
            .copied()
            .take(failure.len())
            .eq(failure.encode_utf16())
        {
            *self.signal.lock().unwrap() = Signal::Failed;
        }
    }
}

impl jillclimb_interpreter::SecondaryRealmHost for Services<'_, '_> {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(self.secondary_realms.load(Ordering::Acquire))
    }
}

impl jillclimb_interpreter::StringCompilationHost for Services<'_, '_> {
    type Compilation = jillclimb_host::ScriptGrant;

    /// Tests may invoke eval or a function constructor. Their source uses
    /// the executing realm's cumulative budgets and grants no new services.
    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

impl Host for Services<'_, '_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        // A clustered agent records the shared timeout and wakes its peers.
        // Checking the local clock first would bypass both during realm setup.
        let stopped = match &self.agent {
            Some(agent) => agent.cancelled(),
            None => self.deadline().cancelled(),
        };
        stopped || self.cancelled.load(Ordering::Acquire)
    }

    /// Terminate this case if it needs more memory. Preserve the reason
    /// in the host report even though the interpreter observes cancellation.
    fn refill(
        &self,
        request: jillclimb_interpreter::Request,
    ) -> impl Future<Output = Result<std::num::NonZeroUsize, jillclimb_interpreter::PumpError>> + Send
    {
        self.fault
            .lock()
            .unwrap()
            .get_or_insert(Fault::Exhausted(request.resource));
        self.cancelled.store(true, Ordering::Release);
        std::future::pending()
    }
}

impl jillclimb_interpreter::ClockHost<TryReserveError> for Services<'_, '_> {
    type Clock = TimeSource;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

/// Ordinary requests advance one virtual millisecond per read.
/// Granted agents use their shared elapsed time for waits.
#[derive(Default)]
pub struct TimeSource {
    elapsed: Option<ElapsedClock>,
    counter: AtomicI64,
}

impl jillclimb_interpreter::Clock for TimeSource {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        if let Some(clock) = &self.elapsed {
            return Ok(Some(i64::from(clock.millis())));
        }
        Ok(self
            .counter
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |millis| {
                millis.checked_add(1)
            })
            .ok())
    }
}

impl jillclimb_interpreter::EntropyHost<TryReserveError> for Services<'_, '_> {
    type Entropy = SplitMix64;

    fn entropy(&self) -> &Self::Entropy {
        &self.random
    }
}

/// Deterministic per-request entropy, starting with a fresh zero seed.
#[derive(Default)]
pub struct SplitMix64(AtomicU64);

impl jillclimb_interpreter::Entropy for SplitMix64 {
    type Error = TryReserveError;

    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
        let previous = self.0.fetch_add(STEP, Ordering::Relaxed);
        let mut bits = previous.wrapping_add(STEP);
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Ok(Some(bits ^ (bits >> 31)))
    }
}

impl ExtensionHost for Services<'_, '_> {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        let first = call
            .arguments()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        let result = match service {
            HTML_DDA => HostResult::Return(Value::Null),
            CREATE_REALM => HostResult::CreateRealm(&CHILD),
            EVALUATE => match first {
                Value::String(source) => HostResult::EvaluateScript(source),
                _ => HostResult::Error(ErrorKind::Type),
            },
            DETACH => HostResult::DetachArrayBuffer {
                buffer: first,
                key: call.arguments().get(1).copied(),
            },
            GC => HostResult::CollectGarbage,
            TIMEOUT => self.timeout(call.arguments()),
            SHARE => match call.arguments() {
                [Value::Object(_)] => HostResult::AliasLocalShared {
                    previous: None,
                    next: 0,
                },
                [Value::Object(_), Value::Object(_)] => HostResult::AliasLocalShared {
                    previous: Some(0),
                    next: 1,
                },
                _ => HostResult::Error(ErrorKind::Type),
            },
            PRINT => {
                // TODO(anp) Request guest ToString for non-string arguments.
                let Value::String(id) = first else {
                    return Ok(None);
                };
                match call.string(id) {
                    Ok(units) => self.observe(units),
                    Err(error) => {
                        *self.fault.lock().unwrap() = Some(error);
                        return Ok(None);
                    }
                }
                HostResult::Return(Value::Undefined)
            }
            UNAVAILABLE => return Ok(None),
            _ => {
                let Some(agent) = &self.agent else {
                    return Ok(None);
                };
                return Ok(pin!(agent.extension(service, call)).await);
            }
        };
        Ok(Some(result))
    }
}

impl jillclimb_interpreter::ImportHost for Services<'_, '_> {
    type Imports = jillclimb_host::Imports;
    const IMPORT_TYPE: bool = true;

    fn imports(&self) -> &Self::Imports {
        &self.module_requests
    }
}

impl<C: Copy + Send> jillclimb_interpreter::StackHost<C> for Services<'_, '_> {
    type Callers = Self;

    fn frame_provider(&self) -> &Self::Callers {
        self
    }

    fn call_limit(&self) -> Option<jillclimb_interpreter::CallLimit> {
        self.limited_stack
            .load(Ordering::Acquire)
            .then_some(jillclimb_interpreter::CallLimit {
                depth: 1024,
                prototype: None,
            })
    }
}

jillclimb_host::implement_storage!(Services<'_, '_> => storage, jillclimb_host::Local::ADDRESSABLE_BYTES; entropy, clock, imports, realms, scripts, callers);

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Signal {
    #[default]
    Pending,
    Complete,
    Failed,
}

/// Preserve the identities from the freshly evaluated prelude. A later
/// replacement of the global binding cannot impersonate this constructor.
pub struct HarnessError {
    constructor: ObjectId,
    prototype: ObjectId,
}

impl HarnessError {
    pub fn capture(
        realm: &Realm<'_, Services>,
        global: ObjectId,
    ) -> Result<Option<Self>, ExecutionError<TryReserveError>> {
        let key = b"Test262Error".map(u16::from);
        let Some(binding) = realm.inspect_ordinary(global, &key)? else {
            return Ok(None);
        };
        let OwnValue::Data(Value::Object(constructor)) = binding.value() else {
            return Ok(None);
        };
        let Some(object) = realm.inspect_ordinary(constructor, &b"prototype".map(u16::from))?
        else {
            return Ok(None);
        };
        if !object.is_function() {
            return Ok(None);
        }
        let OwnValue::Data(Value::Object(prototype)) = object.value() else {
            return Ok(None);
        };
        Ok(Some(Self {
            constructor,
            prototype,
        }))
    }

    pub fn matches(
        &self,
        realm: &Realm<'_, Services>,
        object: ObjectId,
    ) -> Result<bool, ExecutionError<TryReserveError>> {
        let key = b"constructor".map(u16::from);
        let Some(thrown) = realm.inspect_ordinary(object, &key)? else {
            return Ok(false);
        };
        if thrown.is_function()
            || thrown.value() != OwnValue::Absent
            || thrown.prototype() != Some(self.prototype)
        {
            return Ok(false);
        }
        let Some(parent) = realm.inspect_ordinary(self.prototype, &key)? else {
            return Ok(false);
        };
        if parent.value() != OwnValue::Data(Value::Object(self.constructor)) {
            return Ok(false);
        }
        let Some(name) = realm.inspect_ordinary(self.constructor, &b"name".map(u16::from))? else {
            return Ok(false);
        };
        let OwnValue::Data(Value::String(id)) = name.value() else {
            return Ok(false);
        };
        realm.with_string(id, |units| units == b"Test262Error".map(u16::from))
    }
}

enum Entry {
    Parent(ObjectId),
    Worker(ObjectId),
}

/// Explicit Test262 host grant. Every worker runs the original script in a
/// separate interpreter. No handles, jobs or mutable globals cross agents.
pub fn with_agents<T>(
    policy: &Policy,
    grant: AgentGrant,
    deadline: Deadline,
    parent: impl for<'a, 'b> FnOnce(&Services<'a, 'b>, &Realm<'_, Services<'a, 'b>>, ObjectId) -> T,
) -> Result<T, AgentError> {
    jillclimb_agents::request(
        grant,
        deadline,
        |agent| {
            let services = Services::clustered(agent, deadline);
            let (realm, Entry::Parent(global)) = services.agent_realm(policy)? else {
                return Err(AgentError::Protocol);
            };
            let result = parent(&services, &realm, global);
            if let Some(error) = services.take_fault() {
                return Err(AgentError::Fault(error));
            }
            Ok(result)
        },
        |agent, source| {
            let services = Services::clustered(agent, deadline);
            let code = jillclimb_host::run(compile(
                &services,
                source,
                CompileOptions::default(),
                policy,
            ))
            .map_err(AgentError::Compilation)?;
            let (realm, Entry::Worker(observer)) = services.agent_realm(policy)? else {
                return Err(AgentError::Protocol);
            };
            services
                .agent
                .as_ref()
                .ok_or(AgentError::Protocol)?
                .ready()?;
            let result = services
                .execute(&realm, &code)
                .map_err(AgentError::Execution)?;
            services.finish_worker(&realm, observer, result)
        },
    )?
}

const fn function(arity: u32, service: ExtensionId) -> HostBinding {
    HostBinding::Function { arity, service }
}
