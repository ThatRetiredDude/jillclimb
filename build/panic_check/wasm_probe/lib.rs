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
    wasm::Values<'_>,
    usize,
    &mut Context<'_>,
) -> Poll<Result<&'static [wasm::HostValue], wasm::HostError>>;
type Module = wasm::Module<Callbacks>;
type Store<'a> = wasm::Store<'a, Callbacks>;
type Resolve = for<'s> fn(&'s Store<'_>, &str, &str) -> Option<wasm::ImportGrant<'s>>;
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
            vacant: |_| Err(wasm::Allocation),
            grow: |_, _| None,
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

impl wasm::module::CatalogHost for Callbacks {
    const RETENTIONS: &'static wasm::module::Retentions = {
        static IDS: wasm::module::Retentions = wasm::module::Retentions::new();
        &IDS
    };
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

    async fn call<'r>(
        &self,
        key: u32,
        arguments: wasm::Values<'_>,
        results: wasm::Results<'r>,
    ) -> Result<wasm::DirectReply<'r>, wasm::HostError> {
        let values = poll_fn(|cx| (self.call)(key, arguments, results.arity(), cx)).await?;
        Ok(results.write(values.iter().copied()))
    }
}

type Append<T> = fn(&mut Buffer<T>, T);
type Suffix<T> = Option<Result<wasm::SuffixWriter<Buffer<T>, T>, wasm::Allocation>>;

pub struct Buffer<T> {
    read: fn(&Self) -> &[T],
    write: fn(&mut Self) -> &mut [T],
    reserve: fn(&mut Self, usize) -> Result<(), wasm::Allocation>,
    vacant: fn(&mut Self) -> Result<Append<T>, wasm::Allocation>,
    grow: fn(&mut Self, usize) -> Suffix<T>,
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

    fn vacant(&mut self) -> Result<impl FnOnce(T), wasm::Allocation> {
        let append = (self.vacant)(self)?;
        Ok(move |item| append(self, item))
    }

    fn grow_vacant(&mut self, len: usize) -> Suffix<T>
    where
        T: Copy,
    {
        (self.grow)(self, len)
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
pub struct Slot<S> {
    acquire: fn() -> S,
    release: fn(S),
}

pub struct Scheduler;

impl wasm::FuelLock for Scheduler {
    type Slot<S: Send> = Slot<S>;

    fn occupied<S>(state: S) -> Slot<S>
    where
        S: Send,
    {
        observe(state);
        black_box(Slot {
            acquire: || loop {
                core::hint::spin_loop();
            },
            release: drop,
        })
    }

    fn with<S, T>(slot: &Slot<S>, edit: impl FnOnce(&mut S) -> T) -> T
    where
        S: Send,
    {
        let mut state = (slot.acquire)();
        let result = edit(&mut state);
        (slot.release)(state);
        result
    }
}

pub struct Inputs<'a> {
    instance: wasm::Instance,
    name: &'a str,
    index: usize,
    function: wasm::CallEntry,
    signature: wasm::SignatureEntry<'a>,
    owner: wasm::TypeEntry<'a>,
    global: wasm::GlobalEntry,
    table: wasm::TableEntry,
    memory: wasm::MemoryEntry,
    tag: wasm::TagEntry,
    arguments: &'a [wasm::HostValue],
    reply: Result<&'a [wasm::HostValue], wasm::CallbackError>,
    suspension: &'a wasm::Suspension,
    operand: wasm::Operand<'a>,
    value: wasm::HostValue,
    wrapped: wasm::HostRef<wasm::WrappedId>,
    reference: wasm::HostRef<wasm::EqRef>,
    exception: wasm::HostException,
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
    retain: fn(Module) -> Result<&'static Module, wasm::Error>,
    bytes: &[u8],
    cache: &wasm::CacheImage<'_>,
    limits: wasm::Limits,
) {
    observe(module.checked_image(host));
    if let Some(metadata) = module.metadata() {
        observe(wasm::export_cache(&metadata));
    }
    observe(module.retain(catalog_id, retain));
    observe(wasm::import_cache(host, bytes, cache, limits));
}

#[inline(never)]
pub fn module_root<'a>(
    drive: Driver,
    store: &mut Store<'a>,
    module: &'a Module,
    resolve: Resolve,
    mirror: &mut wasm::Mirror<'_>,
    inputs: &Inputs<'_>,
) {
    observe(store.admit(module));
    observe(store.begin_import_checks(module));
    expose(drive, store.imports(module));
    expose(drive, store.instantiate(module, resolve));
    expose(drive, store.begin_instantiate(module, resolve));
    observe(store.instance(inputs.index));
    observe(inputs.instance.index());
    observe(store.export(inputs.instance, inputs.name));
    observe(store.export_at(inputs.instance, inputs.index));
    observe(store.entry(inputs.instance, inputs.name));
    observe(store.global_entry(inputs.instance, inputs.name));
    observe(store.table_entry(inputs.instance, inputs.name));
    observe(store.memory_entry(inputs.instance, inputs.name));
    observe(store.tag_entry(inputs.instance, inputs.name));
    observe(store.owner(inputs.owner));
    observe(store.function_index(inputs.function));
    observe(store.signature(inputs.signature));
    expose(drive, store.new_global(module, inputs.value));
    observe(store.global_type(inputs.global));
    observe(store.global(inputs.global));
    expose(drive, store.global_set(inputs.global, inputs.value));
    observe(store.table_type(inputs.table));
    observe(store.table_get(inputs.table, inputs.index));
    expose(
        drive,
        store.table_set(inputs.table, inputs.index, inputs.value),
    );
    expose(
        drive,
        store.table_grow(inputs.table, inputs.index, inputs.value),
    );
    observe(store.memory_type(inputs.memory));
    observe(store.memory_epoch(inputs.memory));
    observe(store.memory(inputs.memory));
    observe(store.memory_mut(inputs.memory));
    observe(store.sync_memory(inputs.memory, mirror));
    expose(drive, store.memory_grow(inputs.memory, inputs.index));
}

#[inline(never)]
pub fn vm_root(
    drive: Driver,
    store: &mut Store<'_>,
    inputs: &Inputs<'_>,
    fuel: u64,
    pump: &wasm::FuelPump<Scheduler>,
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
    expose(drive, store.charge(fuel));
    expose(drive, store.invoke(inputs.function, inputs.arguments));
    expose(drive, store.begin_invoke(inputs.function, inputs.arguments));
    observe(store.pending_call());
    observe(store.values());
    observe(store.suspension_depth());
    expose(drive, store.check_operand(inputs.operand, inputs.value));
    if let Ok(reply) = store.reply_to(inputs.suspension) {
        expose(drive, reply.resume(inputs.reply));
    }
    observe(store.abandon(inputs.suspension));
    observe(store.internal_extern(inputs.wrapped));
    expose(drive, store.wrap_extern(inputs.reference));
    expose(drive, store.exception(inputs.tag, inputs.arguments));
    observe(store.exception_payload(inputs.exception));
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
    if let Ok(sources) = store.sources() {
        for (bytes, catalog_id) in sources {
            observe((bytes, catalog_id));
        }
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
