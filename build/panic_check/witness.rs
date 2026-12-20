//! Concrete entry points for a link-only check. Callbacks leave host decisions
//! and suspension opaque to the optimizer. Nothing here runs the interpreter.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt::Error;
use core::future::{Future, poll_fn};
use core::hint::black_box;
use core::num::NonZeroUsize;
use core::pin::pin;
use core::task::{Context, Poll};

use jillclimb as js;

macro_rules! request {
    ($method:ident, $buffer:ident, $element:ty) => {
        type $buffer = Buffer<$element>;

        fn $method(
            &self,
            count: usize,
        ) -> impl Future<Output = Result<Self::$buffer, Error>> + Send {
            poll_fn(move |cx| (self.$method)(count, cx))
        }
    };
}

macro_rules! storage {
    ($($service:path $(=> $error:ty)? $(, [$($extra:item)*])? { $($method:ident, $buffer:ident, $element:ty;)+ })+) => {
        pub struct Callbacks {
            $($($method: Allocate<$element>,)+)+
            buffer_bytes: Allocate<u8>,
            buffer_slots: Allocate<js::BufferSlot<Buffer<u8>>>,
            module_buffer: Allocate<js::ModuleSlot>,
            gc: fn(usize)->Result<Buffer<js::GcSlot>, js::Fault<Error>>,
            roots: fn(usize)->Result<Buffer<js::RootSlot>,js::Fault<Error>>,
            decision: fn() -> bool,
            refill: fn(js::Request, &mut Context<'_>) -> Poll<Result<NonZeroUsize, js::PumpError>>,
            clock: Response<Option<i64>>,
            random: Response<Option<u64>>,
            suspend: Response<Option<()>>,
            shared: fn(js::SharedId) -> Option<&'static js::SharedMemory<'static>>,
            wake_waiters: fn(),
            escrow: fn(js::SharedId) -> Result<Option<js::SharedEscrow<'static>>, Error>,
            authorize: fn(js::SharedToken) -> Result<Option<js::SharedId>, Error>,
            extension: for<'call> fn(&'call Self, &mut Context<'_>) -> Poll<Result<Option<js::HostResult<'call,Self>>,Error>>,
            resolve: Response<js::ModuleResolution>,
        }

        $(impl $service for Callbacks {
            $(type Error = $error;)?
            $($($extra)*)?
            $(request!($method, $buffer, $element);)+
        })+
    };
}

macro_rules! provider {
    ($service:path, $kind:ident, $method:ident $(, $error:ident)?) => {
        impl $service for Callbacks {
            $(type $error = Error;)?
            type $kind = Self;

            fn $method(&self) -> &Self {
                self
            }
        }
    };
}

type Buffer<T> = &'static mut [T];
type Allocate<T> = fn(usize, &mut Context<'_>) -> Poll<Result<Buffer<T>, Error>>;
type Response<T> = fn(&mut Context<'_>) -> Poll<Result<T, Error>>;
type Program = js::Program<Buffer<u8>>;

storage! {
    js::PatternHost => Error { regexp_pattern, PatternBuffer, js::PatternSlot; }
    js::MatchHost => Error { regexp_match, MatchBuffer, js::MatchFrame; }
    js::NodeHost => Error { parse_nodes, ParseNodes, js::Node; }
    js::ParseFrameHost => Error { parse_frames, ParseFrames, js::ParseFrame; }
    js::LowerHost => Error { lower_frames, LowerFrames, js::LowerFrame; }
    js::DynamicHost => Error { source_buffer, SourceBuffer, u8; }
    js::ImageHost => Error { bytecode_buffer, BytecodeBuffer, u8; }
    js::VerificationHost => Error { verification_slots, VerificationSlots, js::VerificationSlot; }
    js::JsonModuleStorage => Error {
        json_module_units, Units, u16;
        json_module_records, Records, js::JsonModuleSlot;
    }
    js::HeapHost {
        heap_slots, HeapSlots, js::HeapSlot;
        string_units, StringUnits, u16;
    }
    js::BigIntHost { bigint_buffer, BigIntBuffer, u32; }
    js::CollectionHost => Error { collection_buffer, CollectionBuffer, js::CollectionSlot; }
    js::EnvironmentHost => Error { environment_buffer, EnvironmentBuffer, js::EnvironmentSlot; }
    js::ModuleStateHost { module_state_buffer, ModuleStateBuffer, js::ModuleStateSlot; }
    js::ProgramHost { program_buffer, ProgramBuffer, js::ProgramSlot<Buffer<u8>>; }
    js::JobHost, [
        type RequestOwner = js::RequestOwner;

        fn request_arenas() -> &'static js::RequestArenas {
            static ARENAS: js::RequestArenas = js::RequestArenas::new();
            &ARENAS
        }
    ] { job_buffer, JobBuffer, js::JobSlot; }
    js::JsonHost { json_buffer, JsonBuffer, js::JsonRecord; }
    js::FrameHost<js::Activation> => Error {
        frames, Frames, js::Frame<js::Activation>;
    }
    js::RegisterHost => Error { registers, Registers, js::Value; }
    js::SuspensionHost<js::Activation, Buffer<js::Value>> => Error {
        suspensions, Suspensions, js::SuspensionSlot<js::Activation, Buffer<js::Value>>;
    }
}

impl js::Host for Callbacks {
    type Error = Error;

    fn cancelled(&self) -> bool {
        (self.decision)()
    }
    fn refill(
        &self,
        request: js::Request,
    ) -> impl Future<Output = Result<NonZeroUsize, js::PumpError>> + Send {
        poll_fn(move |cx| (self.refill)(request, cx))
    }
}

provider!(js::RegisterAccess, Values, register_provider, StackError);
provider!(js::StackHost<js::Activation>, Callers, frame_provider);
provider!(
    js::SuspensionAccess<js::Activation>,
    Parked,
    suspension_provider
);
provider!(
    js::EnvironmentAccess,
    EnvironmentStorage,
    environment_provider,
    EnvironmentError
);
provider!(js::StringCompilationHost, Compilation, string_compilation);
provider!(js::SecondaryRealmHost, Realms, secondary_realms);
provider!(js::ImportHost, Imports, imports);
provider!(js::ClockHost<Error>, Clock, clock);
provider!(js::EntropyHost<Error>, Entropy, entropy);

impl js::StringCompilationPermission for Callbacks {
    fn granted(&self) -> bool {
        (self.decision)()
    }
}

impl js::SecondaryRealmPermission for Callbacks {
    fn granted(&self) -> bool {
        (self.decision)()
    }
}

impl js::ImportPermission for Callbacks {
    fn granted(&self) -> bool {
        (self.decision)()
    }
}

impl js::Clock for Callbacks {
    type Error = Error;

    fn utc_millis(&self) -> impl Future<Output = Result<Option<i64>, Error>> + Send {
        poll_fn(self.clock)
    }
}

impl js::Entropy for Callbacks {
    type Error = Error;

    fn random_bits(&self) -> impl Future<Output = Result<Option<u64>, Error>> + Send {
        poll_fn(self.random)
    }
}

impl js::ExtensionHost for Callbacks {
    fn extension(
        request: js::HostDispatch<'_, Self>,
    ) -> impl Future<Output = Result<Option<js::HostResult<'_, Self>>, Error>> + Send {
        let (host, service, call) = request.into_parts();
        black_box((service, call));
        poll_fn(move |cx| (host.extension)(host, cx))
    }
}

impl js::BufferHost for Callbacks {
    request!(buffer_bytes, BufferBytes, u8);
    request!(buffer_slots, BufferSlots, js::BufferSlot<Buffer<u8>>);

    fn can_suspend(&self) -> bool {
        (self.decision)()
    }

    fn suspend(
        &self,
        signal: js::WaitSignal<'_>,
        deadline: Option<i64>,
    ) -> impl Future<Output = Result<Option<()>, Error>> + Send {
        black_box((signal, deadline));
        poll_fn(self.suspend)
    }

    fn wake_waiters(&self) {
        (self.wake_waiters)();
    }

    fn escrow_shared(&self, key: js::SharedId) -> Result<Option<js::SharedEscrow<'_>>, Error> {
        (self.escrow)(key)
    }

    fn authorize_shared(&self, token: js::SharedToken) -> Result<Option<js::SharedId>, Error> {
        (self.authorize)(token)
    }

    fn shared_memory(&self, key: js::SharedId) -> Option<&js::SharedMemory<'_>> {
        (self.shared)(key)
    }
}

impl js::ModuleLoader for Callbacks {
    type Error = Error;
    const STATIC_IMPORT_ATTRIBUTES: &'static [&'static str] = &["type"];
    request!(module_buffer, ModuleBuffer, js::ModuleSlot);

    fn resolve(
        &self,
        key: js::ModuleKey,
        request: js::ModuleRequest<'_>,
    ) -> impl Future<Output = Result<js::ModuleResolution, Error>> + Send {
        black_box((key, request));
        poll_fn(self.resolve)
    }

    fn resolve_dynamic(
        &self,
        request: js::DynamicRequest<'_>,
    ) -> impl Future<Output = Result<js::ModuleResolution, Error>> + Send {
        black_box(request);
        poll_fn(self.resolve)
    }
}

impl js::RootHost for Callbacks {
    type Lock<T: Send> = Slot<T>;
    type RootSlots = Buffer<js::RootSlot>;
    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, js::Fault<Error>> {
        (self.roots)(len)
    }
}

impl js::Runtime for Callbacks {
    type GcSlots = Buffer<js::GcSlot>;
    fn gc_slots(&self, len: usize) -> Result<Self::GcSlots, js::Fault<Error>> {
        (self.gc)(len)
    }
}

/// Keep lock operations opaque even when an extension constructs a realm
/// and immediately installs its service in that realm.
pub struct Slot<T> {
    acquire: fn() -> T,
    release: fn(T),
}

impl<T> js::Lock<T> for Slot<T> {
    fn occupied(value: T) -> Self {
        drop(black_box(value));
        black_box(Self {
            acquire: || loop {
                core::hint::spin_loop();
            },
            release: drop,
        })
    }

    fn with(&self, edit: impl FnOnce(&mut T)) {
        let mut value = (self.acquire)();
        edit(&mut value);
        (self.release)(value);
    }
}

pub struct Codec {
    record: fn() -> Result<Option<js::CacheRecord<'static>>, Error>,
    read: fn() -> Result<Option<js::Atom>, Error>,
    write: fn(js::Atom) -> Result<(), Error>,
}

impl js::CacheReader for Codec {
    type Error = Error;
    fn next_record(&mut self) -> Result<Option<js::CacheRecord<'_>>, Error> {
        (self.record)()
    }
}

impl js::SnapshotReader for Codec {
    type Error = Error;
    fn read(&mut self) -> Result<Option<js::Atom>, Error> {
        (self.read)()
    }
}

impl js::SnapshotWriter for Codec {
    type Error = Error;
    fn write(&mut self, atom: js::Atom) -> Result<(), Error> {
        (self.write)(atom)
    }
}

pub type Driver = fn(&mut dyn FnMut(&mut Context<'_>) -> bool);

pub struct RealmInputs<'h> {
    host: &'h Callbacks,
    policy: &'h js::Policy,
    template: &'h js::Pristine<Callbacks>,
    parent: Option<js::ObjectHandle>,
    object: js::ObjectHandle,
    owned: js::OwnedObject<'h>,
    saved: js::SavedObject,
    name: &'h str,
    key: &'h [u16],
    binding: js::HostBinding,
    method: u32,
    service: Option<js::ExtensionId>,
    shared: js::SharedId,
    string: js::StringHandle,
    resource: js::Resource,
    bigint: js::BigIntHandle,
}

pub fn observe<T>(value: T) {
    drop(black_box(value));
}

/// The driver can resume after Pending or leave a suspended future to drop.
#[inline(never)]
pub fn expose(drive: Driver, future: impl Future) {
    let mut future = pin!(future);
    drive(&mut |cx| black_box(future.as_mut().poll(cx)).is_ready());
}

#[inline(never)]
pub fn compiler_root(
    drive: Driver,
    host: &Callbacks,
    source: &str,
    options: js::CompileOptions,
    policy: &js::Policy,
) {
    expose(drive, js::parse(host, source, options, policy));
    expose(drive, js::compile(host, source, options, policy));
    let mut sites = [js::SourceSite::default()];
    expose(
        drive,
        js::compile_with_sites(host, source, options, policy, &mut sites),
    );
    expose(drive, js::TextModule::new(source).compile(host, policy));
    expose(
        drive,
        js::JsonModule::new(source).compile(host, host, policy),
    );
}

#[inline(never)]
pub fn cache_root(
    drive: Driver,
    host: &Callbacks,
    source: &str,
    options: js::CompileOptions,
    policy: &js::Policy,
    program: &Program,
    codec: &mut Codec,
) {
    expose(
        drive,
        js::import_cache(host, source, options, policy, codec),
    );
    let mut reader = js::export_cache(program);
    while let Ok(Some(record)) = js::CacheReader::next_record(&mut reader) {
        black_box(record);
    }
}

#[inline(never)]
pub fn vm_root(
    drive: Driver,
    realm: &js::Realm<'_, Callbacks>,
    program: &Program,
    inputs: &RealmInputs<'_>,
    receiver: js::ValueHandle,
    args: &[js::ValueHandle],
    bytes: &[u8],
) {
    expose(drive, js::Pristine::new(inputs.host, inputs.policy));
    observe(js::Realm::new(inputs.host, inputs.policy));
    observe(js::Realm::from_template(
        inputs.host,
        inputs.policy,
        inputs.template,
    ));
    expose(
        drive,
        realm.install(inputs.parent, inputs.name, inputs.binding),
    );
    expose(
        drive,
        realm.install_constructor(inputs.parent, inputs.name, inputs.binding, inputs.method),
    );
    let object = inputs.object;
    observe(realm.bind_function(object, inputs.service));
    if let Some(service) = inputs.service {
        observe(realm.claim_restored_function(inputs.saved, service, || Ok(())));
    }
    expose(drive, realm.bind_shared(object, inputs.shared));
    expose(drive, realm.execute(program));
    let mut frames = [js::GuestFrame::default()];
    let mut names = [0];
    let mut trace = js::ExceptionTrace::new(&mut frames, &mut names);
    expose(drive, realm.execute_with_trace(program, &mut trace));
    observe(trace.frames().next());
    observe(trace.truncated());
    expose(drive, realm.execute_owned(program));
    expose(drive, realm.execute_owned_object(program));
    if let Ok(value) = realm.retain(receiver) {
        expose(drive, realm.call_owned(&value, Some(&value), &[&value]));
        observe(realm.value_handle(&value));
        observe(value.try_clone());
        if let Ok(id) = realm.persist(value) {
            observe(realm.claim(id));
        }
    }
    expose(drive, realm.execute_object(program));
    expose(drive, realm.execute_value(program));
    expose(drive, realm.call(object, receiver, args));
    expose(drive, realm.call_object(&inputs.owned, receiver, args));
    expose(drive, realm.parse_json(bytes));
    expose(drive, realm.run_next_job());
    expose(drive, realm.poll_timeout());
    observe(realm.restored_object(inputs.saved));
    observe(realm.used(inputs.resource));
    observe(realm.has_ready_job());
    observe(realm.has_unhandled_rejection());
    observe(realm.unhandled_rejections());
    observe(realm.promise_result(object));
    observe(realm.error_kind(receiver));
    observe(realm.inspect_object(object, inputs.key));
    observe(realm.inspect_bindings(|name, kind, value| {
        observe((name, kind, value));
        core::ops::ControlFlow::Continue(())
    }));
    observe(realm.preview_object(object, bytes.len(), |key, value| {
        observe((key, value));
        core::ops::ControlFlow::Continue(())
    }));
    observe(realm.with_string(inputs.string, |units| observe(units)));
    observe(realm.with_bigint(inputs.bigint, |sign, limbs| observe((sign, limbs))));
}

#[inline(never)]
pub fn module_root<'h>(
    drive: Driver,
    realm: &mut js::Realm<'h, Callbacks>,
    queue: &'h js::WaitQueue<'h>,
    loader: &Callbacks,
    key: js::ModuleKey,
    programs: &[Program],
) {
    observe(realm.join_wait_queue(queue));
    expose(drive, realm.execute_module(key, programs, loader));
    expose(drive, realm.execute_module_value(key, programs, loader));
    observe(realm.pending_module(|request| observe(request)));
    expose(drive, realm.run_next_module_job(programs, loader));
}

#[inline(never)]
pub fn snapshot_root(
    drive: Driver,
    realm: &js::Realm<'_, Callbacks>,
    host: &Callbacks,
    policy: &js::Policy,
    checkpoint: &js::Checkpoint,
    codec: &mut Codec,
    resolve: fn(js::HostFunctionKey) -> Result<Option<js::ExtensionId>, Error>,
) -> Result<js::CapturedCheckpoint, js::SnapshotError<Error, Error>> {
    expose(drive, js::Realm::restore(host, policy, checkpoint, codec));
    expose(
        drive,
        js::Realm::restore_with_functions(host, policy, checkpoint, codec, resolve),
    );
    expose(drive, realm.wait_snapshot(codec));
    realm.wake_snapshot();
    realm.snapshot(codec)
}
