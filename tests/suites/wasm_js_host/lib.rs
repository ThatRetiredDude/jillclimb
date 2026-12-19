//! An isolated Wasm store and module arena for each JavaScript test realm.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

use jillclimb::{
    Clock, ClockHost, Entropy, EntropyHost, ExtensionHost, ExtensionId, Host, HostDispatch,
    HostResult, Value,
};
use jillclimb_extension_wasm::{Bridge, CatalogEntry, Modules, RestoreModules};
use jillclimb_host::{SplitMix64, TickClock, storage};
use jillclimb_wasm_host::{Local, Slots};
use willclimb::{self as wasm, Limits, Policy, PumpError, Request, Storage};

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

/// Install only for the pending Wasm import test.
pub const REQUEST: ExtensionId = ExtensionId::new(4);

/// Release a local transfer of the saved bridge callee.
pub const RELEASE: ExtensionId = ExtensionId::new(5);
const EMPTY: jillclimb::RealmSetup = jillclimb::RealmSetup::new(None, &[]);

#[derive(Default)]
pub struct Wasm {
    pub local: Local,
    pub max_callbacks: Option<usize>,
    pub replay_module: std::sync::atomic::AtomicBool,
    pub reject_modules: std::sync::atomic::AtomicBool,
    pub max_modules: Option<usize>,
    limits: Option<wasm::EmbeddingLimits>,
    occupied: AtomicUsize,
    modules: ModuleSlot,
}

#[derive(Default)]
struct ModuleSlot {
    value: OnceLock<CatalogEntry<Wasm>>,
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

    pub fn retained_modules(&self) -> usize {
        let mut slot = &self.modules;
        let mut count = 0;
        while slot.value.get().is_some() {
            count += 1;
            let Some(next) = slot.next.get() else { break };
            slot = next;
        }
        count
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
        self.limits.as_ref().or_else(|| self.local.limits())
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

impl wasm::module::CatalogHost for Wasm {
    const RETENTIONS: &'static wasm::module::Retentions = {
        static IDS: wasm::module::Retentions = wasm::module::Retentions::new();
        &IDS
    };
}

impl Modules for Wasm {
    fn retain(&self, module: CatalogEntry<Self>) -> Result<&CatalogEntry<Self>, wasm::Error> {
        if self
            .reject_modules
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(wasm::Error::Allocation);
        }
        if self
            .replay_module
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let mut slot = &self.modules;
            while let Some(next) = slot.next.get() {
                slot = next;
            }
            return slot.value.get().ok_or(wasm::Error::InvalidState);
        }
        let mut slot = &self.modules;
        let mut value = module;
        // Only a new permanent slot counts against the shared capacity.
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
    pub cancelled: Arc<AtomicBool>,
    pub stop_native: AtomicBool,
    /// Report storage faults as guest exceptions so the bridge stays live.
    pub throw_invalid_state: bool,
    imports: jillclimb_host::Imports,
    pub fault: Mutex<Option<RefreshFault>>,
    assets: Option<&'a [Vec<u8>]>,
    pub request: Option<&'a OnceLock<jillclimb::PromiseKeys>>,
    pub release: Option<&'a OnceLock<jillclimb::RootKey>>,
    pub bridge: Mutex<Option<Bridge<'a, Wasm>>>,
}

impl<'a> Javascript<'a> {
    pub fn new(host: &'a Wasm, policy: Policy, limits: Limits) -> Self {
        Self {
            clock: TickClock::default(),
            random: SplitMix64::default(),
            children: false,
            cancelled: Arc::default(),
            stop_native: AtomicBool::new(false),
            throw_invalid_state: false,
            imports: jillclimb_host::Imports::default(),
            fault: Mutex::new(None),
            request: None,
            release: None,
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
            cancelled: Arc::default(),
            stop_native: AtomicBool::new(false),
            throw_invalid_state: false,
            imports: jillclimb_host::Imports::default(),
            fault: Mutex::new(None),
            request: None,
            release: None,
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
        self.cancelled.load(SeqCst)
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
    const OWNERS: Option<&'static jillclimb::ExtensionOwners> = {
        static OWNERS: jillclimb::ExtensionOwners = jillclimb::ExtensionOwners::new();
        Some(&OWNERS)
    };

    fn native_service(&self, service: ExtensionId) -> bool {
        if self.stop_native.swap(false, SeqCst) {
            self.cancelled.store(true, SeqCst);
        }
        service == SERVICE
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, mut call) = request.into_parts();
        if service == REQUEST
            && let Some(request) = host.request
        {
            let pending = std::pin::pin!(call.pending_promise()).await.unwrap();
            let (reply, keys) = pending.persist().unwrap();
            assert!(request.set(keys).is_ok());
            return Ok(Some(HostResult::Forward(reply)));
        }
        if service == RELEASE
            && let Some(key) = host.release.and_then(OnceLock::get)
        {
            let released = match call.release(*key) {
                Ok(()) => true,
                Err(jillclimb::Fault::InvalidState) => false,
                Err(error) => panic!("{error:?}"),
            };
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Boolean(
                released,
            ))));
        }
        if service == CHILD && host.children {
            return Ok(Some(HostResult::CreateRealm(&EMPTY)));
        }
        if service == ASSET
            && let Some(assets) = host.assets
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
                .prepare_write(1)
                .map_err(|_| Error::Wasm(wasm::Error::Argument))?
            else {
                return Err(Error::Wasm(wasm::Error::Argument));
            };
            if source.len() != target.byte_length() {
                return Err(Error::Wasm(wasm::Error::Argument));
            }
            target.into_mut().copy_from_slice(source);
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Undefined)));
        }
        if service != SERVICE {
            return Ok(None);
        }
        // Select the immutable method, never a guest argument. A coercion
        // can suspend the call and resume it several times.
        let method = call.method_id();
        let refused = host.fault.lock().unwrap().take_if(|fault| {
            let before = matches!(
                fault,
                RefreshFault::Refused(_) | RefreshFault::Prototype(_) | RefreshFault::SkipGrowth
            ) || matches!(fault, RefreshFault::SkipResume) && call.resumed().is_some();
            before && Some(fault.method() as u32) == method
        });
        if matches!(refused, Some(RefreshFault::SkipResume)) {
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Number(0.0))));
        }
        if matches!(refused, Some(RefreshFault::SkipGrowth)) {
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Number(1.0))));
        }
        if matches!(refused, Some(RefreshFault::Prototype(_))) {
            const PROTOTYPE: u32 = 2;
            let native = call
                .native()
                .ok_or(Error::Wasm(wasm::Error::InvalidState))?;
            let [_, state, Value::Object(callee)] = *native.arguments() else {
                return Err(Error::Wasm(wasm::Error::Argument));
            };
            return Ok(Some(native.finish(jillclimb::NativeResult::Call {
                callee,
                receiver: Value::Undefined,
                new_target: None,
                args: jillclimb::HostArguments::None,
                resume: jillclimb::HostResume {
                    step: PROTOTYPE,
                    state,
                },
            })));
        }
        if refused.is_some() {
            let native = call
                .native()
                .ok_or(Error::Wasm(wasm::Error::InvalidState))?;
            return Ok(Some(
                native.finish(jillclimb::NativeResult::Throw(Value::Null)),
            ));
        }
        // A cancelled future retires the store. Never expose partially
        // committed guest work or hold the mutex while waiting for fuel.
        // Move the store in place to avoid large copies on the poll stack.
        let mut held = None;
        std::mem::swap(&mut held, &mut *host.bridge.lock().unwrap());
        let bridge = held
            .as_mut()
            .ok_or(Error::Wasm(wasm::Error::InvalidState))?;
        let result = std::pin::pin!(bridge.dispatch(call)).await;
        std::mem::swap(&mut *host.bridge.lock().unwrap(), &mut held);
        // Target the completed return or deliberately replace the request
        // for a guest callback. The VM must preserve that continuation.
        if let Ok(reply) = &result {
            let fault = host.fault.lock().unwrap().take_if(|fault| {
                !matches!(
                    fault,
                    RefreshFault::Refused(_)
                        | RefreshFault::Prototype(_)
                        | RefreshFault::SkipGrowth
                        | RefreshFault::SkipResume
                ) && Some(fault.method() as u32) == method
                    && matches!(fault, RefreshFault::LoseCallback) != reply.native_returned()
            });
            match fault {
                Some(RefreshFault::Lost(_) | RefreshFault::LoseCallback) => {
                    return Ok(Some(HostResult::Throw(jillclimb::Immediate::Null)));
                }
                Some(RefreshFault::RejectGrowth) => {
                    return Ok(Some(HostResult::Error(jillclimb::ErrorKind::Range)));
                }
                Some(RefreshFault::JobsAfterTableWrite) => {
                    return Ok(Some(HostResult::RunPromiseJobs));
                }
                Some(RefreshFault::ReplaceGrowth) => {
                    return Ok(Some(HostResult::Return(jillclimb::Immediate::Number(0.0))));
                }
                Some(
                    RefreshFault::Refused(_)
                    | RefreshFault::Prototype(_)
                    | RefreshFault::SkipGrowth
                    | RefreshFault::SkipResume,
                )
                | None => {}
            }
        }
        if host.throw_invalid_state && matches!(result, Err(wasm::Error::InvalidState)) {
            return Ok(Some(HostResult::Throw(jillclimb::Immediate::Null)));
        }
        result.map(Some).map_err(Error::Wasm)
    }
}

/// Native method selectors persisted in the private bridge context.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Method {
    Module = 16,
    Validate = 17,
    Instance = 64,
    Function = 65,
    Global = 96,
    GlobalValue = 97,
    GlobalSet = 98,
    Table = 99,
    TableGrow = 101,
    TableGet = 102,
    TableSet = 103,
    MemoryBuffer = 105,
    MemoryGrow = 106,
}

#[derive(Clone, Copy)]
pub enum RefreshFault {
    Refused(Method),
    Lost(Method),
    LoseCallback,
    Prototype(Method),
    JobsAfterTableWrite,
    RejectGrowth,
    SkipGrowth,
    SkipResume,
    ReplaceGrowth,
}

impl RefreshFault {
    const fn method(self) -> Method {
        match self {
            Self::Refused(method) | Self::Lost(method) | Self::Prototype(method) => method,
            Self::LoseCallback | Self::SkipResume => Method::Function,
            Self::JobsAfterTableWrite => Method::TableSet,
            Self::RejectGrowth | Self::SkipGrowth | Self::ReplaceGrowth => Method::MemoryGrow,
        }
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
