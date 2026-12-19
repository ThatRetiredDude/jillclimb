//! Link the optional WebAssembly service with the same opaque hosts as the
//! standalone interpreter checks. The linker never runs these entry points.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::num::NonZeroUsize;

use jillclimb as js;
use jillclimb_extension_wasm::{
    Bridge, Checkpoint, Modules, RestoreCatalog, RestoreModules, SavedBinding, realm,
};
use jillclimb_panic_check::{Callbacks, Driver, expose, observe};
use jillclimb_wasm_probe::{Buffer, Callbacks as WasmCallbacks, Codec};
use willclimb as wasm;

type Module = jillclimb_extension_wasm::CatalogEntry<Registry>;

/// The bridge needs stable references to modules compiled by guest code.
pub struct Registry {
    host: WasmCallbacks,
    reserve: fn(usize) -> Result<(), wasm::Error>,
    retain: fn(Module) -> Result<&'static Module, wasm::Error>,
}

impl wasm::Storage for Registry {
    type Buffer<T: Send + Sync> = Buffer<T>;

    fn buffer<T>(&self) -> Buffer<T>
    where
        T: Send + Sync,
    {
        self.host.buffer()
    }

    fn cancelled(&self) -> bool {
        self.host.cancelled()
    }

    fn limits(&self) -> Option<&wasm::EmbeddingLimits> {
        self.host.limits()
    }
}

impl wasm::module::CatalogHost for Registry {
    const RETENTIONS: &'static wasm::module::Retentions = {
        static IDS: wasm::module::Retentions = wasm::module::Retentions::new();
        &IDS
    };
}

impl wasm::Host for Registry {
    fn allow_callback(&self, pending: usize) -> Result<(), wasm::HostError> {
        self.host.allow_callback(pending)
    }

    fn refill(
        &self,
        request: wasm::Request,
    ) -> impl Future<Output = Result<NonZeroUsize, wasm::PumpError>> + Send {
        self.host.refill(request)
    }

    fn call<'r>(
        &self,
        key: u32,
        arguments: wasm::Values<'_>,
        results: wasm::Results<'r>,
    ) -> impl Future<Output = Result<wasm::DirectReply<'r>, wasm::HostError>> + Send {
        self.host.call(key, arguments, results)
    }
}

impl Modules for Registry {
    fn retain(&self, module: Module) -> Result<&Module, wasm::Error> {
        (self.retain)(module)
    }
}

impl RestoreModules for Registry {
    type Lease<'a> = ();

    fn reserve_modules(&self, count: usize) -> Result<(), wasm::Error> {
        (self.reserve)(count)
    }
}

pub struct Inputs<'a> {
    js: &'a Callbacks,
    wasm: &'a Registry,
    policy: &'a wasm::Policy,
    limits: wasm::Limits,
    service: js::ExtensionId,
    key: js::HostFunctionKey,
}

#[inline(never)]
pub fn bridge_root(drive: Driver, inputs: &Inputs<'_>) {
    observe(Bridge::new(
        inputs.wasm,
        inputs.policy.clone(),
        inputs.limits,
    ));
    expose(drive, realm(inputs.js, inputs.policy, inputs.service));
    expose(
        drive,
        jillclimb_extension_wasm::realm_with_key(
            inputs.js,
            inputs.policy,
            inputs.service,
            inputs.key,
        ),
    );
}

/// Accept a live bridge and an unknown guest request so all operations
/// remain reachable, including those that require a bound service.
#[inline(never)]
pub fn dispatch_root(
    drive: Driver,
    bridge: &mut Bridge<'_, Registry>,
    call: js::HostCall<'_, Callbacks>,
) {
    expose(drive, bridge.dispatch(call));
    observe(bridge.usage());
}

#[inline(never)]
pub fn bridge_snapshot_root(
    drive: Driver,
    bridge: &Bridge<'_, Registry>,
    inputs: &Inputs<'_>,
    saved: &Checkpoint<SavedBinding>,
    codec: &mut Codec,
    restored: &js::Realm<'_, Callbacks>,
    heap: &mut jillclimb_panic_check::Codec,
) {
    if let Some(bound) = bridge.bound() {
        observe(bound.snapshot(codec));
        observe(bound.snapshot_pair(restored, heap, codec));
    }
    expose(drive, async {
        let mut catalog = RestoreCatalog::new(inputs.wasm);
        if let Ok(pending) = core::pin::pin!(Bridge::restore(
            &mut catalog,
            inputs.policy.clone(),
            inputs.limits,
            saved,
            codec,
        ))
        .await
        {
            observe(pending.trusted_rebind(restored, inputs.service));
        }
    });
}
