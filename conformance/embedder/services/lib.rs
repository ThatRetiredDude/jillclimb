//! Deterministic, per-request capabilities for the conformance host.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::TryReserveError;

use jillclimb::{
    ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host, HostBinding, HostCall,
    HostResult, ObjectId, OwnValue, Realm, Value,
};

const PRINT: ExtensionId = ExtensionId::new(0);
const UNAVAILABLE: ExtensionId = ExtensionId::new(1);
const HTML_DDA: ExtensionId = ExtensionId::new(2);
const EVALUATE: ExtensionId = ExtensionId::new(3);
const DETACH: ExtensionId = ExtensionId::new(4);
const GC: ExtensionId = ExtensionId::new(5);

/// A call to `print` is observable only by this request. No output is
/// written to the result channel and no state survives into another realm.
#[derive(Default)]
pub struct Services {
    signal: Cell<Signal>,
    fault: Cell<Option<Fault<TryReserveError>>>,
    random: Cell<u64>,
}

impl Services {
    /// Install the Test262 globals before evaluating any harness scripts.
    /// Unsupported realm and agent operations are terminal denials.
    pub async fn install(
        realm: &Realm<'_, Self>,
    ) -> Result<ObjectId, ExecutionError<TryReserveError>> {
        realm
            .install(
                None,
                "print",
                HostBinding::Function {
                    arity: 1,
                    service: PRINT,
                },
            )
            .await?;
        let object = realm.install(None, "$262", HostBinding::Object).await?;
        let global = realm
            .install(Some(object), "global", HostBinding::Global)
            .await?;
        realm
            .install(
                Some(object),
                "AbstractModuleSource",
                HostBinding::AbstractModuleSource,
            )
            .await?;
        realm
            .install(
                Some(object),
                "IsHTMLDDA",
                HostBinding::HtmlDda { service: HTML_DDA },
            )
            .await?;
        let agent = realm
            .install(Some(object), "agent", HostBinding::Object)
            .await?;
        // TODO(anp) Enable additional realms and agents when supported.
        for (parent, name, arity, service) in [
            (object, "createRealm", 0, UNAVAILABLE),
            (object, "detachArrayBuffer", 1, DETACH),
            (object, "evalScript", 1, EVALUATE),
            (object, "gc", 0, GC),
            (agent, "start", 1, UNAVAILABLE),
            (agent, "broadcast", 2, UNAVAILABLE),
            (agent, "getReport", 0, UNAVAILABLE),
            (agent, "sleep", 1, UNAVAILABLE),
            (agent, "monotonicNow", 0, UNAVAILABLE),
        ] {
            let binding = HostBinding::Function { arity, service };
            realm.install(Some(parent), name, binding).await?;
        }
        Ok(global)
    }

    pub fn signal(&self) -> Signal {
        self.signal.get()
    }

    pub fn take_fault(&self) -> Option<Fault<TryReserveError>> {
        self.fault.take()
    }

    fn observe(&self, units: &[u16]) {
        let failure = "Test262:AsyncTestFailure:";
        if units
            .iter()
            .copied()
            .eq("Test262:AsyncTestComplete".encode_utf16())
        {
            self.signal.set(match self.signal.get() {
                Signal::Pending => Signal::Complete,
                Signal::Complete | Signal::Failed => Signal::Failed,
            });
        } else if units
            .iter()
            .copied()
            .take(failure.len())
            .eq(failure.encode_utf16())
        {
            self.signal.set(Signal::Failed);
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

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        Ok(Some(0))
    }

    /// `SplitMix64` with the same initial seed in each realm.
    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        let mut bits = self.random.get().wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.random.set(bits);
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
                        self.fault.set(Some(error));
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

host::implement_storage!(Services);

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
