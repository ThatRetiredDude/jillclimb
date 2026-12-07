//! Deterministic, per-request capabilities for the conformance host.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use jillclimb_interpreter::{
    ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host, HostBinding, HostCall,
    HostResult, ObjectId, OwnValue, Realm, RealmSetup, Value,
};

const PRINT: ExtensionId = ExtensionId::new(0);
const UNAVAILABLE: ExtensionId = ExtensionId::new(1);
const HTML_DDA: ExtensionId = ExtensionId::new(2);
const EVALUATE: ExtensionId = ExtensionId::new(3);
const DETACH: ExtensionId = ExtensionId::new(4);
const GC: ExtensionId = ExtensionId::new(5);
const CREATE_REALM: ExtensionId = ExtensionId::new(6);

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
// TODO(anp) Grant agent operations when the guest scheduler supports them.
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

/// All realms of a request share these services. Each request starts
/// with fresh state and no authority to create secondary realms.
#[derive(Default)]
pub struct Services {
    signal: Mutex<Signal>,
    fault: Mutex<Option<Fault<TryReserveError>>>,
    clock: AtomicI64,
    random: AtomicU64,
    secondary_realms: AtomicBool,
    module_requests: AtomicBool,
}

impl Services {
    /// Install the Test262 globals before evaluating any harness scripts.
    /// Secondary realms receive the same API but no harness globals.
    pub async fn install(
        &self,
        realm: &Realm<'_, Self>,
    ) -> Result<ObjectId, ExecutionError<TryReserveError>> {
        for &(name, binding) in GLOBALS {
            realm.install(None, name, binding).await?;
        }
        let object = realm.install(None, "$262", HostBinding::Object).await?;
        let mut global = None;
        for &(name, binding) in GROUP {
            let id = realm.install(Some(object), name, binding).await?;
            if matches!(binding, HostBinding::Global) {
                global = Some(id);
            }
        }
        let agent = realm
            .install(Some(object), "agent", HostBinding::Object)
            .await?;
        for &(name, binding) in AGENT {
            realm.install(Some(agent), name, binding).await?;
        }
        let global = global.ok_or(ExecutionError::Fault(Fault::InvalidState))?;
        self.secondary_realms.store(true, Ordering::Release);
        Ok(global)
    }

    /// Allow requests after harness setup. Each load still requires a
    /// separate grant from this subject's in-memory fixture registry.
    pub fn enable_module_requests(&self) {
        self.module_requests.store(true, Ordering::Release);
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

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }

    /// Tests may invoke eval or a function constructor. Their source uses
    /// the executing realm's cumulative budgets and grants no new services.
    fn allow_string_compilation(&self) -> bool {
        true
    }

    fn allow_secondary_realms(&self) -> bool {
        self.secondary_realms.load(Ordering::Acquire)
    }

    fn allow_dynamic_import(&self) -> bool {
        self.module_requests.load(Ordering::Acquire)
    }

    /// Start each request at the Unix epoch. Advancing one millisecond
    /// per read lets elapsed-time loops progress without a system clock.
    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        Ok(self
            .clock
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |millis| {
                millis.checked_add(1)
            })
            .ok())
    }

    /// `SplitMix64` with the same initial seed in each request.
    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
        let previous = self.random.fetch_add(STEP, Ordering::Relaxed);
        let mut bits = previous.wrapping_add(STEP);
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Ok(Some(bits ^ (bits >> 31)))
    }
}

impl ExtensionHost for Services {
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
            // Test262 requires an exception when forced collection is unavailable.
            GC => HostResult::Error(ErrorKind::Error),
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
            _ => return Ok(None),
        };
        Ok(Some(result))
    }
}

jillclimb_host::implement_storage!(Services);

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

const fn function(arity: u32, service: ExtensionId) -> HostBinding {
    HostBinding::Function { arity, service }
}
