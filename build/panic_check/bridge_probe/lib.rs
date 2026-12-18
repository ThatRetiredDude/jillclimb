//! Link the optional WebAssembly service with the same opaque hosts as the
//! standalone interpreter checks. The linker never runs these entry points.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::num::NonZeroUsize;

use jillclimb as js;
use jillclimb_extension_wasm::{Bridge, Checkpoint, Modules, realm};
use jillclimb_panic_check::{Callbacks, Driver, expose, observe};
use jillclimb_wasm_probe::{Buffer, Callbacks as WasmCallbacks, Codec};
use willclimb as wasm;

type Module = wasm::Module<Registry>;

/// The bridge needs stable references to modules compiled by guest code.
pub struct Registry {
    host: WasmCallbacks,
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

    fn call(
        &self,
        key: u32,
        arguments: &[wasm::Value],
        results: &mut [wasm::Value],
    ) -> impl Future<Output = Result<(), wasm::HostError>> + Send {
        self.host.call(key, arguments, results)
    }
}

impl Modules for Registry {
    fn retain(&self, module: Module) -> Result<&Module, wasm::Error> {
        (self.retain)(module)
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
    saved: &Checkpoint,
    codec: &mut Codec,
    restored: &js::Realm<'_, Callbacks>,
) {
    observe(bridge.snapshot(codec));
    expose(
        drive,
        Bridge::restore(
            inputs.wasm,
            inputs.policy.clone(),
            inputs.limits,
            saved,
            codec,
        ),
    );
    observe(saved.trusted_rebind(restored, inputs.service));
}
