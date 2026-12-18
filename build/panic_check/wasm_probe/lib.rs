//! Link-only entry points for willclimb. The caller supplies existing stores,
//! modules and callbacks so the optimizer cannot assume an empty guest.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::hint::black_box;
use core::num::NonZeroUsize;
use core::pin::pin;
use core::task::{Context, Poll};

use willclimb as wasm;

type Driver = fn(&mut dyn FnMut(&mut Context<'_>) -> bool);
type Call = fn(
    u32,
    &[wasm::Value],
    &mut [wasm::Value],
    &mut Context<'_>,
) -> Poll<Result<(), wasm::HostError>>;
type Module = wasm::Module<Callbacks>;
type Store<'a> = wasm::Store<'a, Callbacks>;
type Resolve = fn(&Store<'_>, &str, &str) -> Option<wasm::Extern>;
type Authorize = fn(wasm::Instance, &str, &str, u32) -> Option<u32>;

pub struct Callbacks {
    limits: Option<wasm::EmbeddingLimits>,
    cancelled: fn() -> bool,
    allow: fn(usize) -> Result<(), wasm::HostError>,
    refill: fn(wasm::Request, &mut Context<'_>) -> Poll<Result<NonZeroUsize, wasm::PumpError>>,
    call: Call,
}

impl wasm::Storage for Callbacks {
    type Buffer<T: Send + Sync> = Buffer<T>;

    fn buffer<T>(&self) -> Buffer<T>
    where
        T: Send + Sync,
    {
        // A generic buffer can contain borrowed values. Keep the slice
        // lifetimes tied to the buffer and hide its contents from LLVM.
        black_box(Buffer {
            read: |_| &[],
            write: |_| &mut [],
            reserve: |_, _| Err(wasm::Allocation),
            push: |_, _| Err(wasm::Allocation),
            pop: |_| None,
            truncate: |_, _| {},
        })
    }

    fn cancelled(&self) -> bool {
        (self.cancelled)()
    }

    fn limits(&self) -> Option<&wasm::EmbeddingLimits> {
        self.limits.as_ref()
    }
}

impl wasm::Host for Callbacks {
    fn allow_callback(&self, pending: usize) -> Result<(), wasm::HostError> {
        (self.allow)(pending)
    }

    fn refill(
        &self,
        request: wasm::Request,
    ) -> impl Future<Output = Result<NonZeroUsize, wasm::PumpError>> + Send {
        poll_fn(move |cx| (self.refill)(request, cx))
    }

    fn call(
        &self,
        key: u32,
        arguments: &[wasm::Value],
        results: &mut [wasm::Value],
    ) -> impl Future<Output = Result<(), wasm::HostError>> + Send {
        poll_fn(move |cx| (self.call)(key, arguments, results, cx))
    }
}

pub struct Buffer<T> {
    read: fn(&Self) -> &[T],
    write: fn(&mut Self) -> &mut [T],
    reserve: fn(&mut Self, usize) -> Result<(), wasm::Allocation>,
    push: fn(&mut Self, T) -> Result<(), wasm::Allocation>,
    pop: fn(&mut Self) -> Option<T>,
    truncate: fn(&mut Self, usize),
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        (self.read)(self)
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        (self.write)(self)
    }
}

impl<T: Send + Sync> wasm::Buffer<T> for Buffer<T> {
    fn reserve(&mut self, capacity: usize) -> Result<(), wasm::Allocation> {
        (self.reserve)(self, capacity)
    }

    fn push(&mut self, item: T) -> Result<(), wasm::Allocation> {
        (self.push)(self, item)
    }

    fn pop(&mut self) -> Option<T> {
        (self.pop)(self)
    }

    fn truncate(&mut self, len: usize) {
        (self.truncate)(self, len);
    }
}

pub struct Codec {
    read: fn() -> Result<Option<wasm::Record<'static>>, wasm::SnapshotError>,
    write: fn(wasm::Record<'_>) -> Result<(), wasm::SnapshotError>,
}

impl wasm::SnapshotReader for Codec {
    fn read(&mut self) -> Result<Option<wasm::Record<'_>>, wasm::SnapshotError> {
        (self.read)()
    }
}

impl wasm::SnapshotWriter for Codec {
    fn write(&mut self, record: wasm::Record<'_>) -> Result<(), wasm::SnapshotError> {
        (self.write)(record)
    }
}

/// The scheduler supplies an existing pump, so each poll can see a
/// different request, grant or registered waker.
pub struct Slot {
    acquire: fn() -> wasm::FuelState,
    release: fn(wasm::FuelState),
}

impl wasm::FuelLock for Slot {
    fn new(state: wasm::FuelState) -> Self {
        observe(state);
        Self {
            acquire: || loop {
                core::hint::spin_loop();
            },
            release: drop,
        }
    }

    fn with<T>(&self, edit: impl FnOnce(&mut wasm::FuelState) -> T) -> T {
        let mut state = (self.acquire)();
        let result = edit(&mut state);
        (self.release)(state);
        result
    }
}

pub struct Inputs<'a> {
    instance: wasm::Instance,
    name: &'a str,
    index: usize,
    export: wasm::Extern,
    arguments: &'a [wasm::Value],
    reply: Result<&'a [wasm::Value], wasm::Error>,
    operand: wasm::Operand,
    value: wasm::Value,
    reference: wasm::Reference,
    mirror: wasm::MirrorId,
    direction: wasm::SyncDirection,
    release: fn(wasm::MemoryId) -> Result<(), wasm::Error>,
    transfer: fn(wasm::MemoryId, wasm::MirrorTransfer<'_>) -> Result<(), wasm::Error>,
}

fn observe<T>(value: T) {
    drop(black_box(value));
}

/// The driver may resume the same future or drop it while suspended.
#[inline(never)]
fn expose(drive: Driver, future: impl Future) {
    let mut future = pin!(future);
    drive(&mut |cx| black_box(future.as_mut().poll(cx)).is_ready());
}

#[inline(never)]
pub fn compiler_root(
    drive: Driver,
    host: &Callbacks,
    store: &mut Store<'_>,
    bytes: &[u8],
    parts: &[&[u8]],
    limits: &mut wasm::Limits,
    layout: &wasm::CacheLayout,
) {
    observe(wasm::parse(host, bytes, *limits));
    observe(wasm::module::parse_metered(host, bytes, limits, layout));
    expose(drive, store.parse(bytes, limits));
    expose(drive, store.parse_parts(parts, limits));
}

#[inline(never)]
pub fn cache_root(
    host: &Callbacks,
    module: Module,
    catalog_id: usize,
    bytes: &[u8],
    cache: &wasm::CacheImage<'_>,
    limits: wasm::Limits,
) {
    observe(wasm::export_cache(&module));
    observe(module.with_catalog_id(catalog_id));
    observe(wasm::import_cache(host, bytes, cache, limits));
}

#[inline(never)]
pub fn module_root<'a>(
    drive: Driver,
    store: &mut Store<'a>,
    module: &'a Module,
    resolve: Resolve,
    inputs: &Inputs<'_>,
) {
    observe(store.check_module(module));
    observe(store.begin_import_checks(module));
    expose(drive, store.imports(module));
    expose(drive, store.instantiate(module, resolve));
    expose(drive, store.begin_instantiate(module, resolve));
    observe(store.instance(inputs.index));
    observe(inputs.instance.index());
    observe(store.export(inputs.instance, inputs.name));
    observe(store.export_at(inputs.instance, inputs.index));
    observe(store.owner(inputs.export));
    observe(store.function_index(inputs.export));
    observe(store.signature(inputs.export));
    expose(drive, store.new_global(module, inputs.value));
    observe(store.global_type(inputs.export));
    observe(store.global(inputs.export));
    expose(drive, store.global_set(inputs.export, inputs.value));
    observe(store.table_type(inputs.export));
    observe(store.table_get(inputs.export, inputs.index));
    expose(
        drive,
        store.table_set(inputs.export, inputs.index, inputs.value),
    );
    expose(
        drive,
        store.table_grow(inputs.export, inputs.index, inputs.value),
    );
    observe(store.memory_type(inputs.export));
    observe(store.memory_epoch(inputs.export));
    observe(store.memory(inputs.export));
    observe(store.memory_mut(inputs.export));
    observe(store.check_memory_alias(inputs.export, Some(inputs.mirror), inputs.index));
    observe(store.detach_memory_mirror(inputs.export, inputs.mirror, inputs.release));
    observe(store.sync_memory(
        inputs.export,
        inputs.mirror,
        inputs.index,
        inputs.direction,
        inputs.transfer,
    ));
    expose(drive, store.memory_grow(inputs.export, inputs.index));
}

#[inline(never)]
pub fn vm_root(
    drive: Driver,
    store: &mut Store<'_>,
    inputs: &Inputs<'_>,
    fuel: u64,
    pump: &wasm::FuelPump<Slot>,
    request: wasm::Request,
    grant: NonZeroUsize,
) {
    expose(drive, pump.refill(request));
    if let Some(ticket) = pump.request() {
        observe(ticket.request());
        observe(ticket.grant(grant));
    }
    pump.wake();
    observe(store.policy());
    observe(store.entered_guest());
    observe(store.spent());
    observe(store.live());
    expose(drive, store.charge(fuel, inputs.index));
    expose(drive, store.invoke(inputs.export, inputs.arguments));
    expose(drive, store.begin_invoke(inputs.export, inputs.arguments));
    observe(store.pending_call());
    observe(store.values());
    observe(store.suspension_depth());
    expose(drive, store.check_operand(inputs.operand, inputs.value));
    expose(drive, store.resume(inputs.reply));
    observe(store.abandon_to(inputs.index));
    observe(store.internal_extern(inputs.index));
    expose(drive, store.wrap_extern(inputs.reference));
    expose(drive, store.exception(inputs.export, inputs.arguments));
    observe(store.exception_payload(inputs.index));
}

#[inline(never)]
pub fn snapshot_root(
    drive: Driver,
    store: &Store<'_>,
    host: &Callbacks,
    modules: &[&Module],
    checkpoint: &wasm::Checkpoint,
    codec: &mut Codec,
    authorize: Authorize,
) {
    observe(store.retained());
    for source in store.sources() {
        observe(source);
    }
    for id in store.catalog_ids() {
        observe(id);
    }
    observe(store.snapshot(codec));
    expose(
        drive,
        Store::restore(
            host,
            store.policy().clone(),
            checkpoint,
            modules,
            codec,
            authorize,
        ),
    );
}
