//! An isolated Wasm store and module arena for each JavaScript test realm.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use jillclimb::{
    Clock, ClockHost, Entropy, EntropyHost, ExtensionHost, ExtensionId, Host, HostCall, HostResult,
    Value,
};
use jillclimb_extension_wasm::{Bridge, Modules, RestoreModules};
use jillclimb_host::{SplitMix64, TickClock, storage};
use jillclimb_wasm_host::{Local, Slots};
use willclimb::{self as wasm, Limits, Module, Policy, PumpError, Request, Storage};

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

/// Install this service explicitly to expose a new global without the bridge.
pub const CHILD: ExtensionId = ExtensionId::new(3);
const EMPTY: jillclimb::RealmSetup = jillclimb::RealmSetup::new(None, &[]);

#[derive(Default)]
pub struct Wasm {
    pub local: Local,
    pub max_callbacks: Option<usize>,
    pub max_modules: Option<usize>,
    limits: Option<wasm::EmbeddingLimits>,
    occupied: AtomicUsize,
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

    fn admit(&self, count: usize) -> Result<(), wasm::Error> {
        self.occupied
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current
                    .checked_add(count)
                    .filter(|&total| self.max_modules.is_none_or(|max| total <= max))
            })
            .map(|_| ())
            .map_err(|_| wasm::Error::Limit(wasm::Resource::Modules))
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
        // Live compilation owns these slots until the host is dropped.
        self.admit(1)?;
        loop {
            match slot.value.set(value) {
                Ok(()) => return slot.value.get().ok_or(wasm::Error::InvalidState),
                Err(occupied) => value = occupied,
            }
            slot = slot.next.get_or_init(Box::default);
        }
    }
}

impl RestoreModules for Wasm {
    type Lease<'a> = CatalogLease<'a>;

    fn reserve_modules(&self, count: usize) -> Result<Self::Lease<'_>, wasm::Error> {
        self.admit(count)?;
        Ok(CatalogLease { host: self, count })
    }
}

pub struct CatalogLease<'a> {
    host: &'a Wasm,
    count: usize,
}

impl Drop for CatalogLease<'_> {
    fn drop(&mut self) {
        self.host.occupied.fetch_sub(self.count, Ordering::Relaxed);
    }
}

pub struct Javascript<'a> {
    clock: TickClock,
    random: SplitMix64,
    children: bool,
    imports: jillclimb_host::Imports,
    assets: Option<&'a [Vec<u8>]>,
    pub bridge: Mutex<Option<Bridge<'a, Wasm>>>,
}

impl<'a> Javascript<'a> {
    pub fn new(host: &'a Wasm, policy: Policy, limits: Limits) -> Self {
        Self {
            clock: TickClock::default(),
            random: SplitMix64::default(),
            children: false,
            imports: jillclimb_host::Imports::default(),
            assets: None,
            bridge: Mutex::new(Some(Bridge::new(host, policy, limits))),
        }
    }

    /// Plain JavaScript samples need neither a Wasm store nor an asset service.
    pub fn for_sample(host: &'a Wasm, clock: TickClock, assets: &'a [Vec<u8>]) -> Self {
        let assets = (!assets.is_empty()).then_some(assets);
        Self {
            clock,
            random: SplitMix64::default(),
            children: false,
            imports: jillclimb_host::Imports::default(),
            assets,
            bridge: Mutex::new(
                assets.map(|_| Bridge::new(host, Policy::permissive(), Limits::default())),
            ),
        }
    }

    pub fn with_imports(self) -> Self {
        self.imports.set(true);
        self
    }

    pub fn with_children(mut self) -> Self {
        self.children = true;
        self
    }
}

impl Host for Javascript<'_> {
    type Error = Error;

    fn cancelled(&self) -> bool {
        false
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
        self.clock.utc_millis().await.map_err(Error::Storage)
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
        self.random.random_bits().await.map_err(Error::Storage)
    }
}

impl jillclimb::SecondaryRealmHost for Javascript<'_> {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(self.children)
    }
}

impl jillclimb::ImportHost for Javascript<'_> {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.imports
    }
}

jillclimb_host::conformance_host!(Javascript<'_> => js_storage; clock, entropy, realms, imports);

impl ExtensionHost for Javascript<'_> {
    async fn extension(
        &self,
        service: ExtensionId,
        mut call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if service == CHILD && self.children {
            return Ok(Some(HostResult::CreateRealm(&EMPTY)));
        }
        if service == ASSET
            && let Some(assets) = self.assets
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
