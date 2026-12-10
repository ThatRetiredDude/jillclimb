//! An isolated Wasm store and module arena for each JavaScript test realm.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Mutex, OnceLock};

use extension_wasm::{Bridge, Modules};
use jillclimb_host::{implement_storage, storage};
use jillclimb_interpreter::{
    Clock, ClockHost, Entropy, EntropyHost, ExtensionHost, ExtensionId, Host, HostCall, HostResult,
    Value,
};
use jillclimb_services::Services;
use jillclimb_wasm_host::{Local, Slots};
use willclimb_interpreter::{self as wasm, Limits, Module, Policy, PumpError, Request, Storage};

macro_rules! js_storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            storage(count).map_err(Error::Storage)
        }
    };
}

pub const SERVICE: ExtensionId = ExtensionId::new(1);

pub const ASSET: ExtensionId = ExtensionId::new(2);

#[derive(Default)]
pub struct Wasm {
    pub local: Local,
    pub max_callbacks: Option<usize>,
    limits: Option<wasm::EmbeddingLimits>,
    modules: ModuleSlot,
}

#[derive(Default)]
struct ModuleSlot {
    value: OnceLock<Module<Wasm>>,
    next: OnceLock<Box<Self>>,
}

impl Drop for ModuleSlot {
    fn drop(&mut self) {
        let mut next = self.next.take();
        while let Some(mut slot) = next {
            next = slot.next.take();
        }
    }
}

impl Wasm {
    pub fn with_limits(limits: wasm::EmbeddingLimits) -> Self {
        Self {
            limits: Some(limits),
            ..Self::default()
        }
    }
}

impl Storage for Wasm {
    type Buffer<T: Send + Sync> = Slots<T>;

    fn buffer<T>(&self) -> Slots<T>
    where
        T: Send + Sync,
    {
        self.local.buffer()
    }

    fn limits(&self) -> Option<&wasm::EmbeddingLimits> {
        self.limits.as_ref()
    }

    fn cancelled(&self) -> bool {
        self.local.cancelled()
    }
}

impl wasm::Host for Wasm {
    fn allow_callback(&self, pending: usize) -> Result<(), wasm::HostError> {
        if self.max_callbacks.is_some_and(|n| pending >= n) {
            return Err(wasm::HostError::Denied);
        }
        Ok(())
    }

    async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        self.local.pump.refill(request).await
    }
}

impl Modules for Wasm {
    fn retain(&self, module: Module<Self>) -> Result<&Module<Self>, wasm::Error> {
        let mut slot = &self.modules;
        let mut value = module;
        loop {
            match slot.value.set(value) {
                Ok(()) => return slot.value.get().ok_or(wasm::Error::InvalidState),
                Err(occupied) => value = occupied,
            }
            slot = slot.next.get_or_init(Box::default);
        }
    }
}

pub struct Javascript<'a> {
    benchmark: Option<(&'a Services<'static, 'static>, &'a [Vec<u8>])>,
    pub bridge: Mutex<Option<Bridge<'a, Wasm>>>,
}

impl<'a> Javascript<'a> {
    pub fn new(host: &'a Wasm, policy: Policy, limits: Limits) -> Self {
        Self {
            benchmark: None,
            bridge: Mutex::new(Some(Bridge::new(host, policy, limits))),
        }
    }
    pub fn benchmark(
        host: &'a Wasm,
        services: &'a Services<'static, 'static>,
        assets: &'a [Vec<u8>],
    ) -> Self {
        let mut js = Self::new(host, Policy::permissive(), Limits::default());
        js.benchmark = Some((services, assets));
        js
    }
}

impl Host for Javascript<'_> {
    type Error = Error;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_interpreter::StringCompilationHost for Javascript<'_> {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.benchmark.is_some())
    }
}

impl ClockHost<Error> for Javascript<'_> {
    type Clock = Self;

    fn clock(&self) -> &Self {
        self
    }
}

impl Clock for Javascript<'_> {
    type Error = Error;

    async fn utc_millis(&self) -> Result<Option<i64>, Error> {
        match self.benchmark {
            Some((services, _)) => services.clock().utc_millis().await.map_err(Error::Storage),
            None => Ok(None),
        }
    }
}

impl EntropyHost<Error> for Javascript<'_> {
    type Entropy = Self;

    fn entropy(&self) -> &Self {
        self
    }
}

impl Entropy for Javascript<'_> {
    type Error = Error;

    async fn random_bits(&self) -> Result<Option<u64>, Error> {
        match self.benchmark {
            Some((services, _)) => services
                .entropy()
                .random_bits()
                .await
                .map_err(Error::Storage),
            None => Ok(None),
        }
    }
}

implement_storage!(Javascript<'_> => js_storage; scripts, clock, entropy);

impl ExtensionHost for Javascript<'_> {
    async fn extension(
        &self,
        service: ExtensionId,
        mut call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if service == ASSET
            && let Some((_, assets)) = self.benchmark
        {
            let Some(Value::Number(index)) = call.arguments().first() else {
                return Err(Error::Wasm(wasm::Error::Argument));
            };
            let source = assets
                .iter()
                .enumerate()
                .find_map(|(i, bytes)| {
                    (f64::from(u32::try_from(i).ok()?) == *index).then_some(bytes)
                })
                .ok_or(Error::Wasm(wasm::Error::Argument))?;
            let Some(target) = call
                .bytes_mut(1)
                .map_err(|_| Error::Wasm(wasm::Error::Argument))?
            else {
                return Err(Error::Wasm(wasm::Error::Argument));
            };
            if source.len() != target.len() {
                return Err(Error::Wasm(wasm::Error::Argument));
            }
            target.copy_from_slice(source);
            return Ok(Some(HostResult::Return(Value::Undefined)));
        }
        if service != SERVICE {
            return Ok(None);
        }
        // A cancelled future retires the store. Never expose partially
        // committed guest work or hold the mutex while waiting for fuel.
        let mut bridge = self
            .bridge
            .lock()
            .unwrap()
            .take()
            .ok_or(Error::Wasm(wasm::Error::InvalidState))?;
        let result = bridge.dispatch(call).await;
        *self.bridge.lock().unwrap() = Some(bridge);
        result.map(Some).map_err(Error::Wasm)
    }
}

#[derive(Debug)]
pub enum Error {
    Storage(TryReserveError),
    Wasm(wasm::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}
