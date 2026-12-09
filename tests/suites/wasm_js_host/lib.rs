//! An isolated Wasm store and module arena for each JavaScript test realm.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Mutex, OnceLock};

use extension_wasm::{Bridge, Modules};
use jillclimb_host::{implement_storage, storage};
use jillclimb_interpreter::{ExtensionHost, ExtensionId, Host, HostCall, HostResult};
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

pub struct Wasm {
    pub local: Local,
    modules: Box<[OnceLock<Module<Self>>]>,
}

impl Default for Wasm {
    fn default() -> Self {
        Self {
            local: Local::default(),
            modules: std::iter::repeat_with(OnceLock::new).take(512).collect(),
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

    fn cancelled(&self) -> bool {
        self.local.cancelled()
    }
}

impl wasm::Host for Wasm {
    async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        self.local.pump.refill(request).await
    }
}

impl Modules for Wasm {
    fn retain(&self, module: Module<Self>) -> Result<&Module<Self>, wasm::Error> {
        let slot = self
            .modules
            .iter()
            .find(|s| s.get().is_none())
            .ok_or(wasm::Error::Allocation)?;
        slot.set(module).map_err(|_| wasm::Error::InvalidState)?;
        slot.get().ok_or(wasm::Error::InvalidState)
    }
}

pub struct Javascript<'a> {
    pub bridge: Mutex<Option<Bridge<'a, Wasm>>>,
}

impl<'a> Javascript<'a> {
    pub fn new(host: &'a Wasm, policy: Policy, limits: Limits) -> Self {
        Self {
            bridge: Mutex::new(Some(Bridge::new(host, policy, limits))),
        }
    }
}

impl Host for Javascript<'_> {
    type Error = Error;

    fn cancelled(&self) -> bool {
        false
    }
}

implement_storage!(Javascript<'_> => js_storage);

impl ExtensionHost for Javascript<'_> {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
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
