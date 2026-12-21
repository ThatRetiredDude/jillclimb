//! Exercise deferred module authority through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::fmt;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Atom, Capability, Checkpoint, CompileOptions, DynamicRequest, ErrorKind, ExecutionError,
    ExtensionHost, Fault, FuelPump, Goal, Host, Limit, ModuleKey, ModuleLoader, ModuleRequest,
    ModuleResolution, ModuleSlot, Policy, Program, PumpError, Realm, ReferrerId, Request, Resource,
    SnapshotError, SnapshotReader, SnapshotWriter, Value, ValueHandle, compile, export_cache,
    import_cache,
};
use jillclimb_host::{Local, RealmFuel, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (ModuleStateBuffer, module_state_buffer, $element:ty) => {
        type ModuleStateBuffer = ModuleRows<$element>;
        async fn module_state_buffer(
            &self,
            count: usize,
        ) -> Result<Self::ModuleStateBuffer, Self::Error> {
            if count > 1 {
                pause(&self.pause_edges).await;
            }
            jillclimb_host::storage(count)
                .map(ModuleRows)
                .map_err(Into::into)
        }
    };
    (JobBuffer, job_buffer, $element:ty) => {
        type JobBuffer = Vec<$element>;
        async fn job_buffer(&self, count: usize) -> Result<Self::JobBuffer, Self::Error> {
            pause(&self.pause_job).await;
            jillclimb_host::storage(count).map_err(Into::into)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

thread_local! {
    static STOP_ON_READ: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static STOP_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static STOPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SWAP_ROWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// Even successful calls reserve space for this error in unoptimized builds.
// Smaller payloads hid an overflow when a restored import ran Array.push.
const PAYLOAD: usize = 64 - size_of::<TryReserveError>();
const DRAIN: jillclimb::ExtensionId = jillclimb::ExtensionId::new(0);
const ADAPTER: jillclimb::ExtensionId = jillclimb::ExtensionId::new(1);
const _: () = assert!(size_of::<Diagnostic>() == 64);

#[derive(PartialEq)]
enum StopAt {
    Append,
    Visit,
    Finish,
}

struct ModuleRows<T>(Vec<T>);

impl<T> AsRef<[T]> for ModuleRows<T> {
    fn as_ref(&self) -> &[T] {
        if let Some(count) = STOP_AFTER.get() {
            STOP_AFTER.set(count.checked_sub(1));
            if count == 0 {
                STOPPED.set(true);
            }
        }
        if STOP_ON_READ.get() == Some(0) {
            STOPPED.set(true);
        }
        &self.0
    }
}

impl<T> AsMut<[T]> for ModuleRows<T> {
    fn as_mut(&mut self) -> &mut [T] {
        STOPPED.set(false);
        if let Some(remaining) = STOP_ON_READ.get() {
            STOP_ON_READ.set(remaining.checked_sub(1));
        }
        if SWAP_ROWS.replace(false) {
            self.0.swap(0, 1);
        }
        &mut self.0
    }
}

#[derive(Debug)]
#[repr(C, align(16))]
struct Diagnostic {
    cause: TryReserveError,
    report: [u8; PAYLOAD],
}

impl From<TryReserveError> for Diagnostic {
    fn from(error: TryReserveError) -> Self {
        Self {
            cause: error,
            report: [0x94; PAYLOAD],
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.cause, out)
    }
}

impl Error for Diagnostic {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.cause)
    }
}

struct Services {
    checks: AtomicUsize,
    pump: FuelPump<RealmFuel>,
    pause_job: AtomicBool,
    pause_edges: AtomicBool,
    enabled: jillclimb_host::Imports,
    fallback: jillclimb_host::Imports,
    replaced: AtomicBool,
    cancel: AtomicBool,
    cancel_imports: AtomicBool,
    strings: bool,
}

impl Services {
    fn new() -> Self {
        Self {
            checks: AtomicUsize::new(0),
            pump: FuelPump::new(),
            pause_job: AtomicBool::new(false),
            pause_edges: AtomicBool::new(false),
            enabled: jillclimb_host::Imports::new(true),
            fallback: jillclimb_host::Imports::default(),
            replaced: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            cancel_imports: AtomicBool::new(false),
            strings: false,
        }
    }
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.strings)
    }
}

impl Host for Services {
    type Error = Diagnostic;

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<std::num::NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Relaxed);
        self.cancel.load(Relaxed) || STOPPED.get()
    }
}

impl ExtensionHost for Services {
    async fn extension(
        request: jillclimb::HostDispatch<'_, Self>,
    ) -> Result<Option<jillclimb::HostResult<'_, Self>>, Self::Error> {
        let (_, service, call) = request.into_parts();
        if service == ADAPTER {
            // Only installation uses this stub. JSTag has one externref.
            const SIGNATURE: f64 = 16.0;
            const EXTERN_REF: f64 = 111.0;
            let status = match call.arguments() {
                [Value::Number(SIGNATURE), _, _, _, Value::Number(0.0)] => EXTERN_REF,
                [Value::Number(SIGNATURE), ..] => -1.0,
                _ => 0.0,
            };
            return Ok(Some(jillclimb::HostResult::Return(
                jillclimb::Immediate::Number(status),
            )));
        }
        Ok((service == DRAIN).then_some(jillclimb::HostResult::RunPromiseJobs))
    }
}
impl jillclimb::ImportHost for Services {
    const IMPORT_TYPE: bool = true;
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        if self.cancel_imports.load(Relaxed) {
            self.cancel.store(true, Relaxed);
        }
        if self.replaced.load(Relaxed) {
            &self.fallback
        } else {
            &self.enabled
        }
    }
}

jillclimb_host::implement_storage!(Services => storage; imports, scripts);

#[derive(Default)]
struct Loader {
    root_identities: AtomicUsize,
    shared: bool,
    other: Option<ModuleResolution>,
    rejection: Option<ErrorKind>,
    calls: AtomicUsize,
    referrer: Mutex<Option<ReferrerId>>,
    links: AtomicUsize,
    suspend_link: AtomicBool,
    deny: AtomicBool,
    suspend: AtomicBool,
    fail: AtomicBool,
}

impl ModuleLoader for Loader {
    fn identity(&self, key: ModuleKey) -> Option<jillclimb::ModuleIdentity> {
        if key == ModuleKey(0) {
            self.root_identities.fetch_add(1, Relaxed);
        }
        self.shared
            .then_some(jillclimb::ModuleIdentity(u64::from(key.0)))
    }
    const STATIC_IMPORT_ATTRIBUTES: &'static [&'static str] = &["type", "mode"];
    type Error = Diagnostic;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, slots: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(slots).map_err(Into::into)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        self.links.fetch_add(1, Relaxed);
        pause(&self.suspend_link).await;
        let name = request.specifier().unwrap();
        if name.clone().eq("self".encode_utf16())
            || (self.shared && name.clone().eq("dep".encode_utf16()))
        {
            Ok(ModuleResolution::Module(ModuleKey(0)))
        } else if name.clone().eq("other".encode_utf16()) {
            Ok(self.other.unwrap_or(ModuleResolution::Denied))
        } else if name.eq("leaf".encode_utf16()) {
            Ok(ModuleResolution::Module(ModuleKey(1)))
        } else {
            Ok(ModuleResolution::Denied)
        }
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        self.calls.fetch_add(1, Relaxed);
        *self.referrer.lock().unwrap() = request.referrer_id();
        pause(&self.suspend).await;
        if self.fail.load(Relaxed) {
            return Err(Vec::<u64>::new()
                .try_reserve_exact(usize::MAX)
                .unwrap_err()
                .into());
        }
        if self.deny.load(Relaxed) {
            return Ok(ModuleResolution::Denied);
        }
        if request.specifier() == [0xd800]
            || request.specifier().iter().copied().eq("dep".encode_utf16())
        {
            Ok(ModuleResolution::Module(ModuleKey(0)))
        } else {
            Ok(ModuleResolution::Rejected(
                self.rejection.unwrap_or(ErrorKind::Syntax),
            ))
        }
    }
}

/// Ordinary import permission without opt-in for the type attribute.
struct Untyped;

impl Untyped {
    // Keep the second restore and its future off the typed host's call stack.
    fn check(policy: &Policy, checkpoint: &Checkpoint, image: &Output, typed: bool) {
        let plain = run(pin!(Realm::restore(
            &Self,
            policy,
            checkpoint,
            &mut image.input()
        )))
        .unwrap();
        if typed {
            assert!(matches!(
                plain.pending_module(|_| panic!("typed request exposed")),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        } else {
            assert_eq!(
                plain.pending_module(|r| r.module_type().is_none()).unwrap(),
                Some(true)
            );
        }
    }
}

impl Host for Untyped {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Untyped {}
impl jillclimb::ImportHost for Untyped {
    type Imports = jillclimb_host::AllowImports;

    fn imports(&self) -> &Self::Imports {
        &jillclimb_host::AllowImports
    }
}
jillclimb_host::implement_storage!(Untyped; imports);

impl ModuleLoader for Untyped {
    type Error = Diagnostic;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, _: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        panic!("typed graph reached the untyped loader")
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        _: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        panic!("typed graph reached the untyped loader")
    }

    async fn resolve_dynamic(
        &self,
        _: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        panic!("typed request reached the untyped loader")
    }
}

async fn pause(once: &AtomicBool) {
    std::future::poll_fn(|cx| {
        if once.swap(false, Relaxed) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

// A debug build reserves stack space for each pinned future in the
// caller, even across disjoint branches. Poll one job per frame.
fn drain(realm: &Realm<'_, Services>, programs: &[Program<Vec<u8>>], loader: &Loader) {
    for _ in 0..32 {
        if !run_load(realm, programs, loader).unwrap() && !run_job(realm).unwrap() {
            return;
        }
    }
    panic!("job drain did not finish");
}

fn program(goal: Goal, source: &str) -> Program<Vec<u8>> {
    run(pin!(compile(
        &Local,
        source,
        CompileOptions {
            goal,
            strict: false
        },
        &Policy::default()
    )))
    .unwrap()
}

// Finish polling the cached program before reserving the restore or job
// future on the same small native stack.
fn execute_cached(realm: &Realm<'_, Services>, copy: &Program<Vec<u8>>) -> Value {
    run(pin!(realm.execute(copy))).unwrap()
}

fn script(realm: &Realm<'_, Services>, source: &str) -> Value {
    script_value(realm, source).raw()
}

fn script_value(realm: &Realm<'_, Services>, source: &str) -> ValueHandle {
    run(pin!(realm.execute_value(&program(Goal::Script, source)))).unwrap()
}

/// Only the oldest job can be inspected. Guest coercions run once, and
/// dropping the caller's source and cache does not change its identity.
#[test]
fn pending_request_is_lazy_and_owned() {
    let source = include_str!("cases/pending_request_is_lazy_and_owned.js");
    let code = program(Goal::Script, source);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let copy = run(import_cache(
            &Local,
            source,
            code.options(),
            &policy,
            &mut export_cache(&code),
        ))
        .unwrap();
        assert_eq!(execute_cached(&realm, &copy), Value::Number(110.0));
        drop(copy);
        assert!(realm.pending_module(|_| ()).unwrap().is_none());
        assert!(run(pin!(realm.run_next_job())).unwrap());
        assert!(matches!(
            run(pin!(realm.run_next_job())),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        assert_eq!(
            realm
                .pending_module(|request| {
                    assert_eq!(request.specifier(), &[0xd800]);
                    assert_eq!(request.referrer().source(), Some(source));
                    assert!(matches!(
                        realm.pending_module(|_| ()),
                        Err(ExecutionError::Busy)
                    ));
                })
                .unwrap(),
            Some(())
        );
        assert_eq!(
            script(
                &realm,
                include_str!("cases/pending_request_is_lazy_and_owned_2.js")
            ),
            Value::Number(111.0)
        );
    }
}

/// Module delivery collects under pressure before another job or snapshot.
#[test]
fn collect_after_import() {
    let host = Services::new();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let loader = Loader::default();
    let code = [program(
        Goal::Module,
        include_str!("cases/collect_after_import.js"),
    )];
    let borrowed = script_value(
        &realm,
        include_str!("cases/restore_requires_a_fresh_grant.js"),
    )
    .object()
    .unwrap();
    let promise = realm.retain_object(borrowed).unwrap();
    assert!(run_load(&realm, &code, &loader).unwrap());
    assert!(matches!(
        realm.promise_result(borrowed),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let current = realm.object_handle(&promise).unwrap();
    assert_eq!(realm.promise_result(current).unwrap(), None);

    // A queued namespace and the host's promise root must relocate together.
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let restored = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input()
    )))
    .unwrap();
    let retained = restored
        .restored_object(checkpoint.object(promise.key()).unwrap())
        .unwrap();
    for (realm, promise) in [(&realm, &promise), (&restored, &retained)] {
        assert!(run_job(realm).unwrap());
        let value = realm
            .promise_result(realm.object_handle(promise).unwrap())
            .unwrap()
            .unwrap();
        assert!(value.object().is_some());
    }
}

/// Identical module images have distinct referrers. Even after collection
/// moves the source, each job presents the inspected identity for a fresh grant.
#[test]
fn referrer_identity() {
    let imports = include_str!("cases/referrer_identity.js");
    let registry = [
        program(Goal::Module, include_str!("cases/referrer_identity_2.js")),
        program(Goal::Module, imports),
        program(Goal::Module, imports),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        let mut previous = None;
        for key in [ModuleKey(1), ModuleKey(2)] {
            let closure = realm
                .retain(script_value(
                    &realm,
                    include_str!("cases/referrer_identity_closure.js"),
                ))
                .unwrap();
            run(pin!(realm.execute_module(key, &registry, &loader))).unwrap();
            let id = realm
                .pending_module(|request| request.referrer_id().unwrap())
                .unwrap()
                .unwrap();
            assert_ne!(Some(id), previous);
            drop(closure);
            realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            for _ in 0..2 {
                assert!(run(pin!(realm.run_next_module_job(&registry, &loader))).unwrap());
                assert_eq!(*loader.referrer.lock().unwrap(), Some(id));
            }
            drain(&realm, &registry, &loader);
            previous = Some(id);
        }
        assert_eq!(loader.calls.load(Relaxed), 4);
        // Without a sharing grant each referrer evaluates the leaf once.
        assert_eq!(
            script(
                &realm,
                include_str!("cases/rejected_async_dependency_precedes_later_siblings_5.js")
            ),
            Value::Number(2.0)
        );
    }
}

/// Restoring an import job preserves its place in the queue and demands
/// fresh authority without consuming a denied request.
#[test]
fn restore_requires_a_fresh_grant() {
    let policy = Policy::default();
    let host = Services::new();
    let realm = Realm::new(&host, &policy);
    script(
        &realm,
        include_str!("cases/restore_requires_a_fresh_grant.js"),
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let other = Services::new();
        // A late cancellation must not publish a restored import grant.
        other.cancel_imports.store(true, Relaxed);
        assert!(matches!(
            run(pin!(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut output.input()
            ))),
            Err(SnapshotError::Fault(Fault::Cancelled))
        ));
        other.cancel_imports.store(false, Relaxed);
        other.cancel.store(false, Relaxed);
        other.enabled.set(false);
        let restored = run(pin!(Realm::restore(
            &other,
            &policy,
            &checkpoint,
            &mut output.input()
        )))
        .unwrap();
        assert!(matches!(
            restored.pending_module(|_| panic!("missing grant")),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        other.enabled.set(true);
        let restored = run(pin!(Realm::restore(
            &other,
            &policy,
            &checkpoint,
            &mut output.input()
        )))
        .unwrap();
        // A restored script at the same index cannot match a stale loader key.
        let previous = realm.pending_module(|r| r.referrer_id().unwrap()).unwrap();
        let current = restored
            .pending_module(|r| r.referrer_id().unwrap())
            .unwrap();
        assert_ne!(previous, current);
        assert_eq!(
            restored
                .pending_module(|r| String::from_utf16(r.specifier()).unwrap())
                .unwrap()
                .as_deref(),
            Some("dep")
        );
    }
}

/// A fuel wait cannot change an existing realm's import permission. A new
/// realm restored from the same pending job must use the restoring host.
#[test]
fn import_permission_is_fixed_across_fuel_waits() {
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/import_permission_is_fixed_across_fuel_waits.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/import_permission_is_fixed_across_fuel_waits_2.js"),
        ),
    ];
    let host = Services::new();
    let loader = Loader::default();
    let mut policy = Policy::default();
    let original = Realm::new(&host, &policy);
    run(pin!(original.execute_module(
        ModuleKey(1),
        &registry,
        &loader
    )))
    .unwrap();
    let mut image = Output::new(Encoding::Varint);
    let checkpoint = original.snapshot(&mut image).unwrap();
    policy.set(
        Resource::Fuel,
        Limit::Finite(original.used(Resource::Fuel).unwrap() + 1),
    );
    let live = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    let mut job = pin!(live.run_next_module_job(&registry, &loader));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(job.as_mut().poll(&mut cx).is_pending());
    let ticket = host.pump.request().unwrap();
    assert_eq!(ticket.request().resource(), Resource::Fuel);
    assert_eq!(loader.calls.load(Relaxed), 0);
    host.enabled.set(false);
    ticket.grant_maximum().unwrap();
    assert!(run(job).unwrap());
    assert_eq!(loader.calls.load(Relaxed), 1);

    let denied = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    host.enabled.set(true);
    assert!(matches!(
        denied.pending_module(|_| panic!("disclosed a denied request")),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    assert!(matches!(
        run_load(&denied, &registry, &loader),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    assert_eq!(loader.calls.load(Relaxed), 1);
}

/// Generated code keeps its defining script or module through restore,
/// indirect eval and native forwarding. Identical Function bodies can
/// therefore resolve the same name to different authorized modules.
#[test]
fn generated_referrers() {
    let define = include_str!("cases/generated_referrers.js");
    let invoke = include_str!("cases/generated_referrers_2.js");
    let definitions = [program(
        Goal::Module,
        include_str!("cases/generated_referrers_3.js"),
    )];
    // A freshly linked import can also coerce a BigInt key before its
    // reaction runs. Dispatch it through the host's pinned FIFO step.
    let callers = [program(
        Goal::Module,
        include_str!("cases/generated_referrers_4.js"),
    )];
    let host = Services {
        strings: true,
        ..Services::new()
    };
    for goal in [Goal::Script, Goal::Module] {
        let original = program(goal, define);
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let copy = run(import_cache(
                    &Local,
                    define,
                    original.options(),
                    &policy,
                    &mut export_cache(&original),
                ))
                .unwrap();
                let realm = Realm::new(&host, &policy);
                execute_cached(&realm, &copy);
                drop(copy);
                let mut output = Output::new(encoding);
                let checkpoint = realm.snapshot(&mut output).unwrap();
                let restored = run(pin!(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut output.input()
                )))
                .unwrap();
                for r in [&realm, &restored] {
                    let loader = Loader::default();
                    script(r, invoke);
                    for index in 0..4 {
                        let (source, expected, registry) = if index == 3 {
                            (invoke, Goal::Script, &callers)
                        } else {
                            (define, goal, &definitions)
                        };
                        assert_eq!(
                            r.pending_module(|request| {
                                assert_eq!(
                                    request.referrer().source(),
                                    Some(source),
                                    "goal={goal:?}, index={index}"
                                );
                                assert_eq!(request.referrer().options().goal, expected.into());
                                assert!(
                                    request.specifier().iter().copied().eq("dep".encode_utf16())
                                );
                            })
                            .unwrap(),
                            Some(())
                        );
                        assert!(run_load(r, registry, &loader).unwrap());
                    }
                    drain(r, &[], &loader);
                    assert_eq!(loader.calls.load(Relaxed), 4);
                    assert_eq!(
                        script(r, include_str!("cases/generated_referrers_5.js")),
                        Value::Boolean(true)
                    );
                }
            }
        }
    }
}

/// A strict tail call may replace several native forwarding frames.
/// Only the defining script may supply the generated function's referrer.
#[test]
fn tail_forwarding_preserves_the_defining_source() {
    let host = Services {
        strings: true,
        ..Services::new()
    };
    let source = include_str!("cases/tail_forwarding_preserves_the_defining_source.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&host, &policy);
        script(&realm, source);
        script(
            &realm,
            include_str!("cases/tail_forwarding_preserves_the_defining_source_2.js"),
        );
        assert_eq!(
            realm
                .pending_module(|request| request.referrer().source() == Some(source))
                .unwrap(),
            Some(true)
        );
    }
}

/// A Function constructed through the host with no active guest source
/// cannot acquire an import referrer by generating another function.
#[test]
fn detached_generator_has_no_loader_authority() {
    let host = Services {
        strings: true,
        ..Services::new()
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&host, &policy);
        let make = |source| run(pin!(realm.execute_value(&program(Goal::Script, source)))).unwrap();
        let ctor = make(include_str!(
            "cases/detached_generator_has_no_loader_authority.js"
        ))
        .object()
        .unwrap();
        let body = make(include_str!(
            "cases/detached_generator_has_no_loader_authority_2.js"
        ));
        let first = run(pin!(realm.call(ctor, ValueHandle::Undefined, &[body])))
            .unwrap()
            .object()
            .unwrap();
        let second = run(pin!(realm.call(first, ValueHandle::Undefined, &[])))
            .unwrap()
            .object()
            .unwrap();
        assert!(matches!(
            run(pin!(realm.call(second, ValueHandle::Undefined, &[]))),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
    }
}

/// A native reaction inherits the source at enqueue, even after restore.
#[test]
fn promise_job_source_survives_restore() {
    check_job_source(
        include_str!("cases/empty.js"),
        include_str!("cases/promise_job_source_survives_restore.js"),
    );
}

/// Registering a dormant reaction does not fix its source.
#[test]
fn promise_job_source_follows_settlement() {
    check_job_source(
        include_str!("cases/register_dormant_reaction.js"),
        include_str!("cases/settle_with_import.js"),
    );
}

/// Thenable assimilation uses the same enqueue context as reaction jobs.
#[test]
fn promise_job_thenable_uses_issuing_source() {
    check_job_source(
        include_str!("cases/empty.js"),
        include_str!("cases/promise_job_thenable_uses_issuing_source.js"),
    );
}

fn check_job_source(before: &str, enqueue: &str) {
    let host = Services {
        strings: true,
        ..Services::new()
    };
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&host, &policy);
        script(&live, before);
        script(&live, enqueue);
        let mut image = Output::new(encoding);
        let saved = live.snapshot(&mut image).unwrap();
        let restored = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut image.input()
        )))
        .unwrap();
        for realm in [&live, &restored] {
            assert!(run_job(realm).unwrap());
            script(realm, include_str!("cases/read_import.js"));
            assert_eq!(
                realm
                    .pending_module(|request| request.referrer().source() == Some(enqueue))
                    .unwrap(),
                Some(true)
            );
        }
    }
}

/// A job can name a real source, never generated bytecode or a missing slot.
#[test]
fn ready_job_requires_a_source_record() {
    const SOURCE_PREFIX: u8 = 254;
    let host = Services {
        strings: true,
        ..Services::new()
    };
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    script(
        &realm,
        include_str!("cases/ready_job_requires_a_source_record.js"),
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let mut input = image.input();
        let mut tape = Vec::new();
        while let Some(atom) = input.read().unwrap() {
            tape.push(atom);
        }
        let origin = tape
            .windows(3)
            .rposition(|w| matches!(w, [Atom::U8(SOURCE_PREFIX), Atom::U32(0), Atom::U8(0)]))
            .unwrap()
            + 1;
        for code in [1, u32::MAX] {
            tape[origin] = Atom::U32(code);
            let mut changed = Output::new(encoding);
            for &atom in &tape {
                changed.write(atom).unwrap();
            }
            assert!(matches!(
                run(pin!(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut changed.input()
                ))),
                Err(SnapshotError::Invalid
                    | SnapshotError::Record(jillclimb::SnapshotRecordError::Reference))
            ));
        }
    }
}

/// A nested drain cannot load an import or skip it to run later reactions.
/// Returning to the guest must leave the rest of its cleanup intact.
#[test]
fn import_during_disposal() {
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    run(pin!(realm.install(
        None,
        "checkpoint",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: DRAIN
        }
    )))
    .unwrap();

    let source = include_str!("cases/import_during_disposal.js");
    assert_eq!(script(&realm, source), Value::Number(1.0));
    assert!(matches!(
        run_job(&realm),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    let loader = Loader::default();
    drain(&realm, &[program(Goal::Module, "")], &loader);
    assert_eq!(loader.calls.load(Relaxed), 1);
    assert_eq!(
        script(&realm, include_str!("cases/import_during_disposal_done.js")),
        Value::Boolean(true)
    );
}

/// A checkpoint cannot catch another job's arbitrary capability completion.
#[test]
fn checkpoint_defers_abrupt_capabilities_in_fifo_order() {
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let marker = script_value(&realm, include_str!("cases/abrupt_capability.js"));
    let marker = realm.retain_object(marker.object().unwrap()).unwrap();
    let mut image = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut image).unwrap();
    let copy = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    let replay = copy
        .restored_object(checkpoint.object(marker.key()).unwrap())
        .unwrap();
    for (realm, marker) in [(&realm, &marker), (&copy, &replay)] {
        run(pin!(realm.install(
            None,
            "checkpoint",
            jillclimb::HostBinding::Function {
                arity: 0,
                service: DRAIN
            }
        )))
        .unwrap();
        assert_eq!(
            script(realm, include_str!("cases/checkpoint_order.js")),
            Value::Boolean(true)
        );
        // Both capability callbacks and direct forwarding deliver to the host.
        for _ in 0..3 {
            assert!(
                matches!(run_job(realm), Err(ExecutionError::Exception(value)) if value == realm.value_handle(marker.as_value()).unwrap())
            );
        }
        assert_eq!(
            script(realm, include_str!("cases/checkpoint_finished.js")),
            Value::Boolean(true)
        );
        assert!(!run_job(realm).unwrap());
    }
}

/// Native jobs run in their own source context, even on another script's stack.
#[test]
fn promise_job_cannot_borrow_checkpoint_authority() {
    let host = Services {
        strings: true,
        ..Services::new()
    };
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    run(pin!(realm.install(
        None,
        "checkpoint",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: DRAIN
        }
    )))
    .unwrap();
    let promise = script_value(&realm, include_str!("cases/promise_with_import.js"));
    let handler = script_value(&realm, include_str!("cases/bind_eval.js"));
    let ValueHandle::Object(then) = script_value(&realm, include_str!("cases/promise_then.js"))
    else {
        panic!()
    };
    run(pin!(realm.call(then, promise, &[handler]))).unwrap();
    script(&realm, include_str!("cases/run_checkpoint.js"));
    assert!(matches!(
        run(pin!(realm.execute(&program(
            Goal::Script,
            include_str!("cases/read_import.js")
        )))),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
}

/// An observer of async disposal inherits the source that enqueued the
/// disposal reaction, even across a tail call and a nested checkpoint.
#[test]
fn disposal_preserves_reaction_source() {
    let host = Services {
        strings: true,
        ..Services::new()
    };
    let policy = Policy::default();
    let launch = include_str!("cases/disposal_preserves_reaction_source.js");
    let release = include_str!("cases/disposal_preserves_reaction_source_2.js");
    for ready in [true, false] {
        let realm = Realm::new(&host, &policy);
        run(pin!(realm.install(
            None,
            "checkpoint",
            jillclimb::HostBinding::Function {
                arity: 0,
                service: DRAIN
            }
        )))
        .unwrap();
        let observer = script_value(
            &realm,
            include_str!("cases/disposal_preserves_reaction_source_3.js"),
        );
        if ready {
            script(&realm, release);
        }
        let ValueHandle::Object(start) = script_value(&realm, launch) else {
            panic!()
        };
        let result = run(pin!(realm.call(start, ValueHandle::Undefined, &[]))).unwrap();
        let ValueHandle::Object(then) = script_value(
            &realm,
            include_str!("cases/disposal_preserves_reaction_source_4.js"),
        ) else {
            panic!()
        };
        run(pin!(realm.call(then, result, &[observer]))).unwrap();
        if !ready {
            script(&realm, release);
        }
        script(
            &realm,
            include_str!("cases/disposal_preserves_reaction_source_5.js"),
        );
        script(
            &realm,
            include_str!("cases/disposal_preserves_reaction_source_6.js"),
        );
        let expected = if ready { launch } else { release };
        assert_eq!(
            realm
                .pending_module(|r| r.referrer().source() == Some(expected))
                .unwrap(),
            Some(true)
        );
    }
}

/// Queue admission charges every request, even an import whose promise
/// has no handlers. Guest code cannot catch exhaustion.
#[test]
fn imports_exhaust_the_job_quota() {
    let host = Services::new();
    let code = program(
        Goal::Script,
        include_str!("cases/imports_exhaust_the_job_quota.js"),
    );
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in 0..=2 {
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let realm = Realm::new(&host, &policy);
            let result = run(pin!(realm.execute(&code)));
            if limit < 2 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
            } else {
                result.unwrap();
                assert!(
                    realm
                        .pending_module(|r| r.specifier() == [97])
                        .unwrap()
                        .unwrap()
                );
            }
        }
    }
}

/// Concurrent and sequential imports share the root namespace, including
/// cyclic references, writable exports, and the dependency's single effect.
#[test]
fn repeated_loads_share_live_bindings() {
    let programs = [
        program(
            Goal::Module,
            include_str!("cases/repeated_loads_share_live_bindings.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/repeated_loads_share_live_bindings_2.js"),
        ),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        script(
            &realm,
            include_str!("cases/repeated_loads_share_live_bindings_3.js"),
        );
        assert_eq!(loader.calls.load(Relaxed), 0);
        drain(&realm, &programs, &loader);
        assert_eq!(loader.calls.load(Relaxed), 2);
        // Both the fresh cyclic graph and its reuse sample the root identity once.
        assert_eq!(loader.root_identities.load(Relaxed), 2);
        assert_eq!(loader.links.load(Relaxed), 4);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/repeated_loads_share_live_bindings_4.js")
            ),
            Value::Boolean(true)
        );
        script(
            &realm,
            include_str!("cases/repeated_loads_share_live_bindings_5.js"),
        );
        loader.deny.store(true, Relaxed);
        assert!(matches!(
            run_load(&realm, &programs, &loader),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        loader.deny.store(false, Relaxed);
        let changed = [program(
            Goal::Module,
            include_str!("cases/repeated_loads_share_live_bindings_6.js"),
        )];
        assert!(matches!(
            run_load(&realm, &changed, &loader),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        drain(&realm, &programs, &loader);
        assert_eq!(loader.calls.load(Relaxed), 5);
        assert_eq!(loader.links.load(Relaxed), 6);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/repeated_loads_share_live_bindings_7.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// A fresh grant for identical wrapper code must not expose a dependency
/// from another graph. Rejection preserves the job for a consistent retry.
#[test]
fn cached_import_requires_the_original_dependencies() {
    for (shared, goal) in [
        (false, Goal::Script),
        (true, Goal::Script),
        (true, Goal::Module),
    ] {
        let registry = [
            program(
                Goal::Module,
                include_str!("cases/cached_import_requires_the_original_dependencies.js"),
            ),
            program(
                Goal::Module,
                include_str!("cases/cached_import_requires_the_original_dependencies_2.js"),
            ),
        ];
        let changed = [
            program(
                Goal::Module,
                include_str!("cases/cached_import_requires_the_original_dependencies.js"),
            ),
            program(
                Goal::Module,
                include_str!("cases/cached_import_requires_the_original_dependencies_3.js"),
            ),
        ];
        let policy = Policy::default();
        let host = Services::new();
        let live = Realm::new(&host, &policy);
        let loader = Loader {
            shared,
            ..Loader::default()
        };
        // A standalone module is itself an evaluated, dependency-free root.
        // Checking its ID instead of the cached wrapper would skip the leaf.
        script(&live, include_str!("cases/cached_import_bindings.js"));
        let caller = program(goal, include_str!("cases/cached_import_caller.js"));
        run(pin!(live.execute(&caller))).unwrap();
        drain(&live, &registry, &loader);
        script(
            &live,
            include_str!("cases/cached_import_requires_the_original_dependencies_5.js"),
        );
        let mut image = Output::new(Encoding::Varint);
        let saved = live.snapshot(&mut image).unwrap();
        let restored = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut image.input()
        )))
        .unwrap();
        for realm in [&live, &restored] {
            assert!(matches!(
                run_load(realm, &changed, &loader),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
            assert_eq!(realm.pending_module(|_| ()).unwrap(), Some(()));
            drain(realm, &registry, &loader);
            assert_eq!(
                script(
                    realm,
                    include_str!("cases/cached_import_requires_the_original_dependencies_6.js")
                ),
                Value::Boolean(true)
            );
        }
    }
}

// The v26 writer (87f6685b) ran these two modules, drained the first import and
// saved a second call to the same load function before dispatch:
//   let effects=0,a,b; const load=()=>import('dep'); load().then(m=>a=m)
//   effects===1 && a.x===41
//   load().then(m=>b=m)
// Only Loader::shared differed. A bare import leaves no binding to infer its target.

/// A private v26 import with no saved edges cannot safely reuse its namespace.
#[test]
fn missing_import_graph() {
    use jillclimb::SnapshotRecordError;
    use jillclimb_fixture_text::Input;

    let file = include_bytes!("private-26.textproto");
    jillclimb_fixture_text::verify(file);
    let (checkpoint, data) = jillclimb_compatibility::fixture(file);
    let host = Services::new();
    let mut input = Input::new(data);
    assert!(matches!(
        run(pin!(Realm::restore(
            &host,
            &Policy::permissive(),
            &checkpoint,
            &mut input
        ))),
        Err(SnapshotError::Record(
            SnapshotRecordError::MissingImportGraph
        ))
    ));
}

/// Shared v26 imports retain their edges. A changed leaf blocks the job;
/// restoring the grant reuses the original namespace without replaying effects.
#[test]
fn migrate_shared_import_graph() {
    use jillclimb_fixture_text::Input;

    let file = include_bytes!("shared-26.textproto");
    jillclimb_fixture_text::verify(file);
    let (checkpoint, data) = jillclimb_compatibility::fixture(file);
    let host = Services::new();
    let mut input = Input::new(data);
    let realm = run(pin!(Realm::restore(
        &host,
        &Policy::permissive(),
        &checkpoint,
        &mut input
    )))
    .unwrap();
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    // The original grant must match the v26 source byte for byte.
    let mut registry = [
        program(Goal::Module, include_str!("cases/shared_26_root.raw.js")),
        program(
            Goal::Module,
            include_str!("cases/rejected_async_dependency_precedes_later_siblings_2.js"),
        ),
    ];
    assert!(matches!(
        run_load(&realm, &registry, &loader),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert_eq!(realm.pending_module(|_| ()).unwrap(), Some(()));
    registry[1] = program(Goal::Module, include_str!("cases/shared_26_leaf.raw.js"));
    drain(&realm, &registry, &loader);
    assert_eq!(
        script(
            &realm,
            include_str!("cases/cached_import_requires_the_original_dependencies_6.js")
        ),
        Value::Boolean(true)
    );
}

/// A transitive dependency must grant the same image. A guest error
/// from its resolver rejects only the new request, not the prior namespace.
#[test]
fn cached_import_rechecks_transitive_grants() {
    let host = Services::new();
    let realm = Realm::new(&host, &Policy::default());
    let mut registry = [
        program(
            Goal::Module,
            include_str!("cases/cached_import_requires_the_original_dependencies.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/cached_import_rechecks_transitive_grants.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/cached_import_rechecks_transitive_grants_2.js"),
        ),
    ];
    let mut loader = Loader {
        other: Some(ModuleResolution::Module(ModuleKey(2))),
        ..Loader::default()
    };
    script(
        &realm,
        include_str!("cases/cached_import_rechecks_transitive_grants_3.js"),
    );
    drain(&realm, &registry, &loader);
    script(
        &realm,
        include_str!("cases/cached_import_rechecks_transitive_grants_4.js"),
    );
    registry[2] = program(
        Goal::Module,
        include_str!("cases/cached_import_rechecks_transitive_grants_5.js"),
    );
    assert!(matches!(
        run_load(&realm, &registry, &loader),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    loader.other = Some(ModuleResolution::Rejected(ErrorKind::Syntax));
    drain(&realm, &registry, &loader);
    assert_eq!(
        script(
            &realm,
            include_str!("cases/cached_import_rechecks_transitive_grants_6.js")
        ),
        Value::Boolean(true)
    );
}

/// A grant cannot merge distinct instances or split one instance in
/// two, even if both leaf images match. A denial cannot expose the cache.
#[test]
fn cached_grants_preserve_dependency_aliases() {
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/cached_grants_preserve_dependency_aliases.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/cached_grants_preserve_dependency_aliases_2.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/cached_grants_preserve_dependency_aliases_2.js"),
        ),
    ];
    let select = |index| Loader {
        other: Some(ModuleResolution::Module(ModuleKey(index))),
        ..Loader::default()
    };
    let host = Services::new();
    for (initial, changed) in [(1, 2), (2, 1)] {
        let realm = Realm::new(&host, &Policy::default());
        script(
            &realm,
            include_str!("cases/cached_import_requires_the_original_dependencies_4.js"),
        );
        drain(&realm, &registry, &select(initial));
        script(
            &realm,
            include_str!("cases/cached_import_requires_the_original_dependencies_5.js"),
        );
        assert!(matches!(
            run_load(&realm, &registry, &select(changed)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert!(matches!(
            run_load(&realm, &registry, &Loader::default()),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        drain(&realm, &registry, &select(initial));
        assert_eq!(
            script(
                &realm,
                include_str!("cases/cached_grants_preserve_dependency_aliases_3.js")
            ),
            Value::Number(f64::from(initial))
        );
    }
}

/// The module's own reaction updates its live 'then' export before the
/// evaluation reaction resolves the import promise with that namespace.
#[test]
fn namespace_then_assimilation() {
    let host = Services::new();
    let programs = [program(
        Goal::Module,
        include_str!("cases/namespace_then_assimilation.js"),
    )];
    let loader = Loader::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    script(
        &realm,
        include_str!("cases/namespace_then_assimilation_2.js"),
    );
    assert!(run_load(&realm, &programs, &loader).unwrap());
    assert_eq!(
        script(
            &realm,
            include_str!("cases/namespace_then_assimilation_3.js")
        ),
        Value::Undefined
    );
    let finished = include_str!("cases/namespace_then_assimilation_4.js");
    let target = Services::new();
    target.enabled.set(false);
    loop {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let saved = realm.snapshot(&mut output).unwrap();
            let replay = run(pin!(Realm::restore(
                &target,
                &policy,
                &saved,
                &mut output.input()
            )))
            .unwrap();
            while run_job(&replay).unwrap() {}
            assert_eq!(script(&replay, finished), Value::Boolean(true));
        }
        if !run_job(&realm).unwrap() {
            break;
        }
    }
    assert_eq!(script(&realm, finished), Value::Boolean(true));
    assert_eq!(loader.calls.load(Relaxed), 1);
}

/// Guest load and link errors become rejections without evaluating a
/// prefix. An evaluation throw is retained and reused by identity.
#[test]
fn guest_rejection_and_failed_evaluation() {
    let host = Services::new();
    let loader = Loader::default();
    let realm = Realm::new(&host, &Policy::default());
    let broken = [
        program(
            Goal::Module,
            include_str!("cases/guest_rejection_and_failed_evaluation.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/guest_rejection_and_failed_evaluation_2.js"),
        ),
    ];
    script(
        &realm,
        include_str!("cases/guest_rejection_and_failed_evaluation_3.js"),
    );
    drain(&realm, &broken, &loader);
    assert_eq!(
        script(
            &realm,
            include_str!("cases/guest_rejection_and_failed_evaluation_4.js")
        ),
        Value::Boolean(true)
    );
    let throws = [program(
        Goal::Module,
        include_str!("cases/guest_rejection_and_failed_evaluation_5.js"),
    )];
    script(
        &realm,
        include_str!("cases/guest_rejection_and_failed_evaluation_6.js"),
    );
    drain(&realm, &throws, &loader);
    assert_eq!(
        script(
            &realm,
            include_str!("cases/guest_rejection_and_failed_evaluation_7.js")
        ),
        Value::Boolean(true)
    );
}

/// Before linking, a failed, abandoned or denied resolution leaves the
/// original request intact. A suspended operation excludes host re-entry.
#[test]
fn suspended_resolver_reentry_and_retry() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/suspended_resolver_reentry_and_retry.js"),
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        script(
            &realm,
            include_str!("cases/suspended_resolver_reentry_and_retry_2.js"),
        );
        let mut cx = Context::from_waker(Waker::noop());
        loader.fail.store(true, Relaxed);
        let Err(ExecutionError::Fault(Fault::Host(error))) = run_load(&realm, &programs, &loader)
        else {
            panic!("lost loader error");
        };
        assert_eq!(error.report, [0x94; PAYLOAD]);
        assert!(error.source().unwrap().is::<TryReserveError>());
        loader.fail.store(false, Relaxed);
        for deny in [false, true] {
            loader.suspend.store(true, Relaxed);
            let mut future = pin!(realm.run_next_module_job(&programs, &loader));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(
                realm.pending_module(|_| ()),
                Err(ExecutionError::Busy)
            ));
            if deny {
                loader.deny.store(true, Relaxed);
                assert!(matches!(
                    future.as_mut().poll(&mut cx),
                    Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::ModuleLoader
                    ))))
                ));
                loader.deny.store(false, Relaxed);
            }
        }
        assert_eq!(realm.pending_module(|_| ()).unwrap(), Some(()));
        drain(&realm, &programs, &loader);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/suspended_resolver_reentry_and_retry_3.js")
            ),
            Value::Number(1.0)
        );
        script(
            &realm,
            include_str!("cases/restore_requires_a_fresh_grant.js"),
        );
        loader.suspend.store(true, Relaxed);
        let mut future = pin!(realm.run_next_module_job(&programs, &loader));
        assert!(future.as_mut().poll(&mut cx).is_pending());
        host.cancel.store(true, Relaxed);
        assert!(matches!(
            future.as_mut().poll(&mut cx),
            Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
        ));
    }
}

/// Switching providers affects the next realm, not a suspended job.
#[test]
fn replacing_the_import_provider() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/replacing_the_import_provider.js"),
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        script(
            &realm,
            include_str!("cases/replacing_the_import_provider_2.js"),
        );
        loader.suspend.store(true, Relaxed);
        let mut job = pin!(realm.run_next_module_job(&programs, &loader));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_pending());
        host.replaced.store(true, Relaxed);
        assert!(run(job).unwrap());
        drain(&realm, &programs, &loader);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/replacing_the_import_provider_3.js")
            ),
            Value::Number(1.0)
        );
    }
}

/// Resolving dependencies uses the same permission across suspension.
#[test]
fn import_permission_through_linking() {
    let programs = [
        program(
            Goal::Module,
            include_str!("cases/import_permission_through_linking.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/import_permission_is_fixed_across_fuel_waits.js"),
        ),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        script(
            &realm,
            include_str!("cases/import_permission_through_linking_2.js"),
        );
        loader.suspend_link.store(true, Relaxed);
        let mut job = pin!(realm.run_next_module_job(&programs, &loader));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_pending());
        host.enabled.set(false);
        assert!(run(job).unwrap());
        drain(&realm, &programs, &loader);
        assert_eq!(loader.links.load(Relaxed), 2);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/suspended_resolver_reentry_and_retry_3.js")
            ),
            Value::Number(42.0)
        );
    }
}

/// Loading two reachable modules charges both before evaluating any
/// body. Reuse at the exact limit does not retain a third module.
#[test]
fn module_limit_counts_reachable_programs() {
    let records = [
        program(
            Goal::Module,
            include_str!("cases/cached_import_requires_the_original_dependencies.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/import_permission_is_fixed_across_fuel_waits.js"),
        ),
    ];
    let host = Services::new();
    let loader = Loader::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for count in 0..=2 {
            policy.set(Resource::Modules, Limit::Finite(count));
            let realm = Realm::new(&host, &policy);
            script(
                &realm,
                include_str!("cases/module_limit_counts_reachable_programs.js"),
            );
            if count < 2 {
                assert!(matches!(
                    run(pin!(realm.run_next_module_job(&records, &loader))),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
                ));
            } else {
                drain(&realm, &records, &loader);
                assert_eq!(
                    script(
                        &realm,
                        include_str!("cases/suspended_resolver_reentry_and_retry_3.js")
                    ),
                    Value::Number(42.0)
                );
            }
        }
    }
}

// Keep one pinned top-level future per native frame when stepping the FIFO.
fn run_load(
    realm: &Realm<'_, Services>,
    programs: &[Program<Vec<u8>>],
    loader: &impl ModuleLoader<Error = Diagnostic>,
) -> Result<bool, ExecutionError<Diagnostic>> {
    run(pin!(realm.run_next_module_job(programs, loader)))
}

fn run_job(realm: &Realm<'_, Services>) -> Result<bool, ExecutionError<Diagnostic>> {
    run(pin!(realm.run_next_job()))
}

fn compare(live: &Realm<'_, Services>, restored: &Realm<'_, Services>, encoding: Encoding) {
    let mut left = Output::new(encoding);
    let mut right = Output::new(encoding);
    let a = live.snapshot(&mut left).unwrap();
    let b = restored.snapshot(&mut right).unwrap();
    assert_eq!(left.bytes(), right.bytes());
    for &resource in Resource::ALL {
        assert_eq!(a.budget().used(resource), b.budget().used(resource));
    }
}

/// Deliveries sharing a namespace must not each revisit the lexical scopes
/// before its module. Restore keeps the original FIFO, snapshot and fuel.
#[test]
fn shared_delivery_restore_work() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/shared_delivery_restore_work.js"),
    )];
    let measure = |scopes, deliveries| {
        let host = Services::new();
        let loader = Loader::default();
        let policy = Policy::permissive();
        let realm = Realm::new(&host, &policy);
        script(
            &realm,
            &format!(
                include_str!("cases/shared_delivery_restore_work.js.in"),
                scopes = scopes,
                deliveries = deliveries
            ),
        );
        for _ in 0..deliveries {
            assert!(run_load(&realm, &programs, &loader).unwrap());
        }
        let mut data = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut data).unwrap();
        host.checks.store(0, Relaxed);
        let copy = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut data.input()
        )))
        .unwrap();
        let checks = host.checks.load(Relaxed);
        compare(&realm, &copy, Encoding::Fixed);
        for _ in 0..2 * deliveries {
            assert!(run_job(&copy).unwrap());
        }
        assert!(!run_job(&copy).unwrap());
        assert_eq!(
            script(
                &copy,
                include_str!("cases/shared_delivery_restore_work_2.js")
            ),
            Value::Number(f64::from(deliveries))
        );
        checks
    };
    // Subtract the cost of the same queue without the unrelated prefix.
    let [one, many] = [1, 64].map(|n| measure(256, n) - measure(0, n));
    assert!(many <= 2 * one, "one: {one}, many: {many}");
}

/// A pending load, a parked module and an atomic waiter share one restored
/// FIFO. Notification cannot skip a denied load or duplicate evaluation.
#[test]
fn import_awaits_shared_notification() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/import_awaits_shared_notification.js"),
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Services::new();
            let live = Realm::new(&host, &policy);
            script(
                &live,
                include_str!("cases/import_awaits_shared_notification_2.js"),
            );
            let loader = Loader::default();
            assert!(run_load(&live, &programs, &loader).unwrap());
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let other = Services::new();
            let restored = run(pin!(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut stream.input()
            )))
            .unwrap();
            for instance in [&live, &restored] {
                loader.deny.store(true, Relaxed);
                assert_eq!(
                    script(
                        instance,
                        include_str!("cases/import_awaits_shared_notification_3.js")
                    ),
                    Value::Number(1.0)
                );
                for result in [run_load(instance, &programs, &loader), run_job(instance)] {
                    assert!(matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::ModuleLoader
                        )))
                    ));
                }
                loader.deny.store(false, Relaxed);
                drain(instance, &programs, &loader);
                assert_eq!(
                    script(
                        instance,
                        include_str!("cases/import_awaits_shared_notification_4.js")
                    ),
                    Value::Boolean(true)
                );
            }
            assert_eq!(loader.calls.load(Relaxed), 5);
            compare(&live, &restored, encoding);
        }
    }
}

/// Pending and settled duplicates each require consent. They run one body
/// and one internal reaction each, regardless of Promise.prototype.then.
#[test]
fn asynchronous_imports_share_one_evaluation() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/asynchronous_imports_share_one_evaluation.js"),
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        let ValueHandle::Object(p) = script_value(
            &realm,
            include_str!("cases/asynchronous_imports_share_one_evaluation_2.js"),
        ) else {
            panic!("missing import promise")
        };
        let ValueHandle::Object(q) = script_value(
            &realm,
            include_str!("cases/asynchronous_imports_share_one_evaluation_3.js"),
        ) else {
            panic!("missing second promise")
        };
        assert!(run_load(&realm, &programs, &loader).unwrap());
        loader.deny.store(true, Relaxed);
        assert!(matches!(
            run_load(&realm, &programs, &loader),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        loader.deny.store(false, Relaxed);
        script(
            &realm,
            include_str!("cases/asynchronous_imports_share_one_evaluation_4.js"),
        );
        assert!(run_load(&realm, &programs, &loader).unwrap());
        assert!(!run_job(&realm).unwrap());
        script(
            &realm,
            include_str!("cases/asynchronous_imports_share_one_evaluation_5.js"),
        );
        // Resume the body, then settle its top-level evaluation promise.
        for _ in 0..2 {
            assert!(run_job(&realm).unwrap());
            assert_eq!(realm.promise_result(p).unwrap(), None);
        }
        assert!(run_job(&realm).unwrap());
        let namespace = realm.promise_result(p).unwrap().unwrap();
        assert!(matches!(namespace, ValueHandle::Object(_)));
        assert_eq!(realm.promise_result(q).unwrap(), None);
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(q).unwrap(), Some(namespace));
        assert_eq!(
            script(
                &realm,
                include_str!("cases/pending_request_is_lazy_and_owned_2.js")
            ),
            Value::Undefined
        );
        assert!(run_job(&realm).unwrap());
        assert_eq!(
            script(
                &realm,
                include_str!("cases/pending_request_is_lazy_and_owned_2.js")
            ),
            Value::Number(42.0)
        );
        let ValueHandle::Object(third) = script_value(
            &realm,
            include_str!("cases/asynchronous_imports_share_one_evaluation_6.js"),
        ) else {
            panic!("missing third promise")
        };
        assert!(run_load(&realm, &programs, &loader).unwrap());
        assert_eq!(realm.promise_result(third).unwrap(), None);
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(third).unwrap(), Some(namespace));
        assert_eq!(loader.calls.load(Relaxed), 4);
        assert_eq!(
            script(
                &realm,
                include_str!("cases/asynchronous_imports_share_one_evaluation_7.js")
            ),
            Value::Number(1.0)
        );
        assert!(!run_job(&realm).unwrap());
    }
}

/// Read the live then export after earlier jobs. Its captured callable
/// survives a change to the export before the separate thenable job.
#[test]
fn asynchronous_import_reads_live_then_once() {
    let host = Services::new();
    let loader = Loader::default();
    let realm = Realm::new(&host, &Policy::default());
    let programs = [program(
        Goal::Module,
        include_str!("cases/asynchronous_import_reads_live_then_once.js"),
    )];
    let ValueHandle::Object(p) = script_value(
        &realm,
        include_str!("cases/restore_requires_a_fresh_grant.js"),
    ) else {
        panic!("missing promise")
    };
    assert!(run_load(&realm, &programs, &loader).unwrap());
    // Body, export update, top-level completion and namespace resolution.
    for _ in 0..4 {
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(p).unwrap(), None);
    }
    script(
        &realm,
        include_str!("cases/asynchronous_import_reads_live_then_once_2.js"),
    );
    assert!(run_job(&realm).unwrap());
    assert_eq!(
        realm.promise_result(p).unwrap(),
        Some(ValueHandle::Number(22.0))
    );
    assert!(!run_job(&realm).unwrap());
}

/// An unreachable await still marks a module asynchronous. Immediate and
/// delayed throws preserve object identity on every authorized request.
#[test]
fn asynchronous_import_rejections() {
    for body in [
        include_str!("cases/asynchronous_import_rejections.js"),
        include_str!("cases/asynchronous_import_rejections_2.js"),
    ] {
        let programs = [program(
            Goal::Module,
            &format!(
                include_str!("cases/asynchronous_import_rejections.js.in"),
                body = body
            ),
        )];
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &Policy::default());
        let reason = script(
            &realm,
            include_str!("cases/asynchronous_import_rejections_3.js"),
        );
        for _ in 0..2 {
            let ValueHandle::Object(p) = script_value(
                &realm,
                include_str!("cases/asynchronous_imports_share_one_evaluation_6.js"),
            ) else {
                panic!("missing promise")
            };
            assert!(run_load(&realm, &programs, &loader).unwrap());
            assert_eq!(realm.promise_result(p).unwrap(), None);
            drain(&realm, &programs, &loader);
            assert!(
                matches!(realm.promise_result(p), Err(ExecutionError::Exception(v)) if v.raw() == reason)
            );
        }
        assert_eq!(
            script(
                &realm,
                include_str!("cases/asynchronous_imports_share_one_evaluation_7.js")
            ),
            Value::Number(1.0)
        );
    }
}

/// Both dormant imports become ready together. Original and tightened
/// restore quotas bypass guest catch handlers and prevent partial delivery.
#[test]
fn asynchronous_import_quota() {
    let programs = [program(
        Goal::Module,
        include_str!("cases/asynchronous_import_quota.js"),
    )];
    let host = Services::new();
    let loader = Loader::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for count in [1, 2] {
            policy.set(Resource::Jobs, Limit::Finite(count));
            let realm = Realm::new(&host, &policy);
            script(&realm, include_str!("cases/asynchronous_import_quota_2.js"));
            for _ in 0..2 {
                script(
                    &realm,
                    include_str!("cases/asynchronous_imports_share_one_evaluation_6.js"),
                );
                assert!(run_load(&realm, &programs, &loader).unwrap());
            }
            if count == 2 {
                let mut tighter = policy.clone();
                tighter.set(Resource::Jobs, Limit::Finite(1));
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    let mut out = Output::new(encoding);
                    let checkpoint = realm.snapshot(&mut out).unwrap();
                    let copy = run(pin!(Realm::restore(
                        &host,
                        &tighter,
                        &checkpoint,
                        &mut out.input()
                    )))
                    .unwrap();
                    script(&copy, include_str!("cases/asynchronous_import_quota_3.js"));
                    assert!(run_job(&copy).unwrap());
                    assert!(matches!(
                        run_job(&copy),
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                    ));
                }
            }
            script(&realm, include_str!("cases/asynchronous_import_quota_3.js"));
            assert!(run_job(&realm).unwrap());
            let result = run_job(&realm);
            if count == 1 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
            } else {
                assert!(result.unwrap());
                for _ in 0..2 {
                    assert!(run_job(&realm).unwrap());
                }
                assert!(!run_job(&realm).unwrap());
            }
        }
    }
}

/// Restored imports can predate or postdate their evaluation promise.
/// Each idle cut must yield the same next state without a new loader grant.
#[test]
fn asynchronous_import_snapshots() {
    let host = Services::new();
    let other = Services::new();
    other.enabled.set(false);
    let loader = Loader::default();
    for tail in [
        include_str!("cases/asynchronous_import_snapshots.js"),
        include_str!("cases/asynchronous_import_snapshots_2.js"),
    ] {
        let programs = [program(
            Goal::Module,
            &format!(
                include_str!("cases/asynchronous_import_snapshots.js.in"),
                tail = tail
            ),
        )];
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let realm = Realm::new(&host, &policy);
                script(
                    &realm,
                    include_str!("cases/asynchronous_import_snapshots_3.js"),
                );
                assert!(run_load(&realm, &programs, &loader).unwrap());
                script(
                    &realm,
                    include_str!("cases/asynchronous_import_snapshots_4.js"),
                );
                assert!(run_load(&realm, &programs, &loader).unwrap());
                for turn in 0..7 {
                    let mut out = Output::new(encoding);
                    let checkpoint = realm.snapshot(&mut out).unwrap();
                    let copy = run(pin!(Realm::restore(
                        &other,
                        &policy,
                        &checkpoint,
                        &mut out.input()
                    )))
                    .unwrap();
                    for instance in [&realm, &copy] {
                        if turn == 0 {
                            assert!(!run_job(instance).unwrap());
                            script(
                                instance,
                                include_str!("cases/asynchronous_import_quota_3.js"),
                            );
                        } else {
                            assert!(run_job(instance).unwrap());
                        }
                    }
                    compare(&realm, &copy, encoding);
                }
                assert!(!run_job(&realm).unwrap());
                let condition = if tail.starts_with("throw") {
                    include_str!("cases/asynchronous_import_snapshots_5.js")
                } else {
                    include_str!("cases/asynchronous_import_snapshots_6.js")
                };
                assert_eq!(
                    script(
                        &realm,
                        &format!(
                            include_str!("cases/asynchronous_import_snapshots_2.js.in"),
                            condition = condition
                        )
                    ),
                    Value::Boolean(true)
                );
            }
        }
    }
}

fn pending_cycle(realm: &Realm<'_, Services>, n: u32) -> [Program<Vec<u8>>; 2] {
    let programs = [
        program(Goal::Module, include_str!("cases/pending_cycle.js")),
        program(Goal::Module, include_str!("cases/pending_cycle_2.js")),
    ];
    script(
        realm,
        &format!(include_str!("cases/pending_cycle.js.in"), n = n),
    );
    let loader = Loader::default();
    assert!(run_load(realm, &programs, &loader).unwrap());
    assert_eq!(loader.calls.load(Relaxed), 1);
    assert_eq!(
        script(realm, include_str!("cases/pending_cycle_3.js")),
        Value::Boolean(true)
    );
    programs
}

/// A second import of a parked cyclic module needs a fresh grant. Once
/// authorized, both requests must resume one evaluation and one live namespace
/// through two consecutive restores with different codecs.
#[test]
fn restored_cyclic_imports() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (first, second) in [
            (Encoding::Fixed, Encoding::Varint),
            (Encoding::Varint, Encoding::Fixed),
        ] {
            let host = Services::new();
            let live = Realm::new(&host, &policy);
            let programs = pending_cycle(&live, 40);
            let mut image = Output::new(first);
            let checkpoint = live.snapshot(&mut image).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Modules), 2);

            let other = Services::new();
            other.enabled.set(false);
            let denied = run(pin!(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut image.input()
            )))
            .unwrap();
            compare(&live, &denied, first);
            let loader = Loader::default();
            assert!(matches!(
                denied.pending_module(|_| panic!("request disclosed without permission")),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            assert!(matches!(
                run_load(&denied, &programs, &loader),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            assert_eq!(loader.calls.load(Relaxed), 0);
            drop(denied);
            other.enabled.set(true);
            let copy = run(pin!(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut image.input()
            )))
            .unwrap();
            for instance in [&live, &copy] {
                let loader = Loader::default();
                let changed = [program(
                    Goal::Module,
                    include_str!("cases/restored_cyclic_imports.js"),
                )];
                assert!(matches!(
                    run_load(instance, &changed, &loader),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                assert!(run_load(instance, &programs, &loader).unwrap());
                assert_eq!(loader.calls.load(Relaxed), 2);
                assert_eq!(loader.links.load(Relaxed), 2);

                assert!(!run_job(instance).unwrap());
                assert_eq!(
                    script(instance, include_str!("cases/restored_cyclic_imports_2.js")),
                    Value::Boolean(true)
                );
            }
            drop(programs);
            compare(&live, &copy, second);
            let mut ready = Output::new(second);
            let checkpoint = copy.snapshot(&mut ready).unwrap();
            drop(copy);
            let target = Services::new();
            target.enabled.set(false);
            let resumed = run(pin!(Realm::restore(
                &target,
                &policy,
                &checkpoint,
                &mut ready.input()
            )))
            .unwrap();
            compare(&live, &resumed, second);
            for instance in [&live, &resumed] {
                let loader = Loader::default();
                drain(instance, &[], &loader);
                assert_eq!(loader.calls.load(Relaxed), 0);
                assert_eq!(
                    script(instance, include_str!("cases/restored_cyclic_imports_3.js")),
                    Value::Boolean(true)
                );
            }
            compare(&live, &resumed, first);
        }
    }
}

/// Keep each checkpoint paired with its exact image in trusted storage.
/// Substituting another well-formed graph must fail host authentication.
/// Restore still checks the module quota and requires a complete stream.
#[test]
fn cyclic_module_image_binding() {
    use jillclimb_snapshot_examples::Input;

    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Services::new();
            let save = |start| {
                let realm = Realm::new(&host, &policy);
                pending_cycle(&realm, start);
                let mut image = Output::new(encoding);
                (realm.snapshot(&mut image).unwrap(), image)
            };
            let left = save(40);
            let right = save(41);
            assert_eq!(left.0.bytes(), right.0.bytes());
            assert_eq!(left.0.budget().policy(), right.0.budget().policy());
            for &resource in Resource::ALL {
                assert_eq!(
                    left.0.budget().used(resource),
                    right.0.budget().used(resource)
                );
            }
            host.enabled.set(false);
            for (saved, wrong, value) in [(&left, &right, 40.0), (&right, &left, 41.0)] {
                let (checkpoint, image) = saved;
                let open = |bytes: &[u8]| {
                    if bytes != image.bytes() {
                        return None;
                    }
                    let mut input = Input::new(encoding, bytes);
                    Some(run(pin!(Realm::restore(&host, &policy, checkpoint, &mut input))).unwrap())
                };
                assert!(open(wrong.1.bytes()).is_none());
                let mut ceiling = policy.clone();
                ceiling.set(Resource::Modules, Limit::Finite(1));
                assert!(matches!(
                    run(pin!(Realm::restore(
                        &host,
                        &ceiling,
                        checkpoint,
                        &mut image.input()
                    ))),
                    Err(SnapshotError::Fault(Fault::Exhausted(Resource::Modules)))
                ));
                let bytes = image.bytes();
                let mut cut = Input::new(encoding, &bytes[..bytes.len() - 1]);
                assert!(matches!(
                    run(pin!(Realm::restore(&host, &policy, checkpoint, &mut cut))),
                    Err(SnapshotError::Codec(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof
                ));
                let restored = open(bytes).unwrap();
                assert_eq!(
                    script(
                        &restored,
                        include_str!("cases/cyclic_module_image_binding.js")
                    ),
                    Value::Number(value)
                );
            }
        }
    }
}

/// A bridge needs exactly one matching promise and the evaluation and
/// namespace of the same module, both before and after becoming ready.
#[test]
fn asynchronous_import_link_validation() {
    use jillclimb::SnapshotRecordError;
    let host = Services::new();
    let loader = Loader::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&host, &policy);
        let request = |source| {
            run(pin!(
                realm.execute_owned_object(&program(Goal::Script, source))
            ))
            .unwrap()
            .unwrap()
        };
        let a = request(include_str!("cases/restore_requires_a_fresh_grant.js"));
        let b = request(include_str!("cases/asynchronous_import_link_validation.js"));
        for source in [
            include_str!("cases/asynchronous_import_link_validation_2.js"),
            include_str!("cases/asynchronous_import_link_validation_3.js"),
        ] {
            assert!(run_load(&realm, &[program(Goal::Module, source)], &loader).unwrap());
        }
        for ready in [false, true] {
            if ready {
                for _ in 0..4 {
                    assert!(run_job(&realm).unwrap());
                }
            }
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(encoding);
                let checkpoint = realm.snapshot(&mut out).unwrap();
                let mut input = out.input();
                let mut tape = Vec::new();
                while let Some(atom) = input.read().unwrap() {
                    tape.push(atom);
                }
                // A dormant record inherits its source from the owning
                // list. A ready one also encodes that source explicitly.
                let owner = |id| {
                    if ready {
                        tape.windows(4)
                            .rposition(|w| {
                                matches!(w,
                            [Atom::U8(4),Atom::U32(_),Atom::U32(x),Atom::U32(_)] if *x == id)
                            })
                            .unwrap()
                            + 2
                    } else {
                        tape.windows(3)
                            .rposition(|w| {
                                matches!(w,
                            [Atom::U8(4),Atom::U32(x),Atom::U32(_)] if *x == id)
                            })
                            .unwrap()
                            + 1
                    }
                };
                let p = owner(realm.object_handle(&a).unwrap().id().index());
                let q = owner(realm.object_handle(&b).unwrap().id().index());
                assert_ne!(tape[p + 1], tape[q + 1]);
                let mut changes = vec![
                    (p, tape[q]),
                    (p + 1, tape[q + 1]),
                    (p + 1, tape[p]),
                    (p + 1, Atom::U32(u32::MAX)),
                ];
                if ready {
                    changes.push((p - 1, tape[q - 1]));
                    changes.push((p - 1, tape[p]));
                }
                for (index, replacement) in changes {
                    let mut changed = Output::new(encoding);
                    for (i, &atom) in tape.iter().enumerate() {
                        changed
                            .write(if i == index { replacement } else { atom })
                            .unwrap();
                    }
                    let error = run(pin!(Realm::restore(
                        &host,
                        &policy,
                        &checkpoint,
                        &mut changed.input()
                    )))
                    .err()
                    .unwrap();
                    if replacement == Atom::U32(u32::MAX) {
                        assert!(
                            matches!(error, SnapshotError::Record(SnapshotRecordError::Reference)),
                            "{index} {error:?}"
                        );
                    } else {
                        // The object exists but the job and its owner disagree.
                        assert!(matches!(error, SnapshotError::Invalid), "{index} {error:?}");
                    }
                }
                let restored = run(pin!(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut out.input()
                )))
                .unwrap();
                drain(&restored, &[], &loader);
                let a = restored
                    .restored_object(checkpoint.object(a.key()).unwrap())
                    .unwrap();
                let b = restored
                    .restored_object(checkpoint.object(b.key()).unwrap())
                    .unwrap();
                let first = restored
                    .promise_result(restored.object_handle(&a).unwrap())
                    .unwrap()
                    .unwrap();
                let second = restored
                    .promise_result(restored.object_handle(&b).unwrap())
                    .unwrap()
                    .unwrap();
                assert_ne!(first, second);
            }
        }
    }
}

/// Module evaluation, nested dependencies and thenable callbacks execute
/// on the same bounded native stack as ordinary evaluation.
#[test]
fn bounded_module_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            repeated_loads_share_live_bindings();
            namespace_then_assimilation();
            asynchronous_imports_share_one_evaluation();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Publishing a queued request after a wait uses the realm's original grant.
#[test]
fn import_permission_at_admission() {
    let code = program(
        Goal::Script,
        include_str!("cases/import_permission_at_admission.js"),
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        host.pause_job.store(true, Relaxed);
        let mut job = pin!(realm.execute(&code));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_pending());
        host.enabled.set(false);
        assert_eq!(run(job).unwrap(), Value::Boolean(true));
        assert_eq!(realm.pending_module(|_| ()).unwrap(), Some(()));
    }
}

/// Restoring immediately before or after settlement preserves the exact
/// guest outcome of a completed import and requires consent to reuse it.
#[test]
fn restored_evaluations_reuse_namespaces_and_thrown_values() {
    let setup = include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values.js");
    for (body, status, check) in [
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_2.js"),
            "++",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_3.js"),
        ),
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_4.js"),
            "--",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_5.js"),
        ),
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_6.js"),
            "--",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_7.js"),
        ),
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_8.js"),
            "--",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_9.js"),
        ),
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_10.js"),
            "--",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_11.js"),
        ),
        (
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_12.js"),
            "--",
            include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values_13.js"),
        ),
    ] {
        let registry = [program(
            Goal::Module,
            &format!(
                include_str!("cases/restored_evaluations_reuse_namespaces_and_thrown_values.js.in"),
                body = body
            ),
        )];
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Services::new();
            let initial = Realm::new(&host, &policy);
            script(&initial, setup);
            let loader = Loader::default();
            assert!(run_load(&initial, &registry, &loader).unwrap());
            let mut limited = policy.clone();
            limited.set(Resource::Modules, Limit::Finite(1));
            for settled in [false, true] {
                if settled {
                    drain(&initial, &registry, &loader);
                }
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    let mut out = Output::new(encoding);
                    let saved = initial.snapshot(&mut out).unwrap();
                    let target = Services::new();
                    let restored = run(pin!(Realm::restore(
                        &target,
                        &limited,
                        &saved,
                        &mut out.input()
                    )))
                    .unwrap();
                    let fresh = Loader::default();
                    drain(&restored, &registry, &fresh);
                    script(
                        &restored,
                        include_str!(
                            "cases/restored_evaluations_reuse_namespaces_and_thrown_values_14.js"
                        ),
                    );
                    fresh.deny.store(true, Relaxed);
                    assert!(matches!(
                        run_load(&restored, &registry, &fresh),
                        Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::ModuleLoader
                        )))
                    ));
                    assert_eq!(fresh.calls.load(Relaxed), 1);
                    fresh.deny.store(false, Relaxed);
                    drain(&restored, &registry, &fresh);
                    assert_eq!(fresh.calls.load(Relaxed), 2);
                    let expect = format!(
                        include_str!(
                            "cases/restored_evaluations_reuse_namespaces_and_thrown_values_2.js.in"
                        ),
                        status = status
                    );
                    assert_eq!(script(&restored, &expect), Value::Boolean(true), "{body}");
                    assert_eq!(script(&restored, check), Value::Boolean(true), "{body}");
                }
            }
            assert_eq!(loader.calls.load(Relaxed), 1);
        }
    }
}

/// A settled dynamic root must retain its evaluation even after all jobs
/// drain. Synchronous or bypassed roots must not acquire one on restore.
#[test]
fn settled_imports_require_their_evaluation_shape() {
    use jillclimb::SnapshotRecordError;
    let host = Services::new();
    let loader = Loader::default();
    for (source, started, bypassed) in [
        (
            include_str!("cases/settled_imports_require_their_evaluation_shape.js"),
            true,
            false,
        ),
        (
            include_str!("cases/settled_imports_require_their_evaluation_shape_2.js"),
            true,
            false,
        ),
        (
            include_str!("cases/settled_imports_require_their_evaluation_shape_3.js"),
            false,
            false,
        ),
        (
            include_str!("cases/settled_imports_require_their_evaluation_shape_4.js"),
            false,
            true,
        ),
    ] {
        let registry = [
            program(Goal::Module, source),
            program(
                Goal::Module,
                include_str!("cases/settled_imports_require_their_evaluation_shape_5.js"),
            ),
        ];
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&host, &policy);
            let Value::Object(other) = script(
                &realm,
                include_str!("cases/settled_imports_require_their_evaluation_shape_6.js"),
            ) else {
                panic!("missing fulfilled promise")
            };
            drain(&realm, &registry, &loader);
            for codec in [Encoding::Fixed, Encoding::Varint] {
                let mut data = Output::new(codec);
                let checkpoint = realm.snapshot(&mut data).unwrap();
                let copy = run(pin!(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut data.input()
                )))
                .unwrap();
                compare(&realm, &copy, codec);
                let mut reader = data.input();
                let mut tape = Vec::new();
                while let Some(atom) = reader.read().unwrap() {
                    tape.push(atom);
                }
                // The imported root is followed by one more module scope
                // when the registry's second module is a dependency.
                let (pos, _) = tape
                    .windows(5)
                    .enumerate()
                    .rev()
                    .filter(|(_, w)| {
                        matches!(
                            **w,
                            [
                                Atom::U8(0),
                                Atom::U32(0),
                                Atom::U8(1),
                                Atom::U32(_),
                                Atom::U8(_)
                            ]
                        )
                    })
                    .nth(usize::from(bypassed))
                    .unwrap();
                assert_eq!(tape[pos + 4], Atom::U8(u8::from(started)), "{source}");
                tape[pos + 4] = Atom::U8(u8::from(!started));
                let size = if started {
                    assert!(matches!(tape.remove(pos + 5), Atom::U32(_)));
                    checkpoint.bytes() - 4
                } else {
                    tape.insert(pos + 5, Atom::U32(other.index()));
                    checkpoint.bytes() + 4
                };
                let mut changed = Output::new(codec);
                for atom in tape {
                    changed.write(atom).unwrap();
                }
                // Bind the exact new logical size so the structural check
                // cannot succeed by rejecting a size discrepancy instead.
                let sized =
                    Checkpoint::from_trusted_parts(&host, checkpoint.budget(), size).unwrap();
                assert!(
                    matches!(
                        run(pin!(Realm::restore(
                            &host,
                            &policy,
                            &sized,
                            &mut changed.input()
                        ))),
                        Err(SnapshotError::Record(SnapshotRecordError::Reference))
                    ),
                    "{source}"
                );
            }
        }
    }
}

/// Type and specifier jointly identify an import. On restore, both the
/// host and the loader must opt in before seeing a fresh or cached request.
/// A resolver returning script code cannot consume the request either.
#[test]
fn typed_import_snapshots() {
    let registry = [program(
        Goal::Module,
        include_str!("cases/typed_import_snapshots.js"),
    )];
    let wrong_goal = [program(
        Goal::Script,
        include_str!("cases/typed_import_snapshots_2.js"),
    )];
    let body = include_str!("cases/typed_import_snapshots_3.js");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let policy = Policy::default();
        let host = Services::new();
        let loader = Loader::default();
        let mut realm = Realm::new(&host, &policy);
        script(&realm, body);
        for typed in [true, false, true] {
            let mut image = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut image).unwrap();
            Untyped::check(&policy, &checkpoint, &image, typed);
            realm = run(pin!(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut image.input()
            )))
            .unwrap();
            host.enabled.set(false);
            let denied = run(pin!(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut image.input()
            )))
            .unwrap();
            assert!(matches!(
                denied.pending_module(|_| ()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            host.enabled.set(true);
            if typed {
                assert!(matches!(
                    run_load(&realm, &wrong_goal, &Loader::default()),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                assert!(matches!(
                    run_load(&realm, &registry, &Untyped),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::ModuleLoader
                    )))
                ));
            }
            assert_eq!(
                realm
                    .pending_module(|request| request.module_type().map(<[u16]>::to_vec))
                    .unwrap(),
                Some(typed.then_some(vec![0xd800]))
            );
            assert!(run_load(&realm, &registry, &loader).unwrap());
        }
        drain(&realm, &registry, &loader);
        assert_eq!(
            script(&realm, include_str!("cases/typed_import_snapshots_4.js")),
            Value::Boolean(true)
        );
        assert_eq!(loader.calls.load(Relaxed), 3);
    }
}

/// A resolver can identify the same module in two graphs. Reuse preserves
/// the original live cells across restore, and needs a grant for that image.
#[test]
fn shared_graph_snapshots() {
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/shared_graph_snapshots.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/shared_graph_snapshots_2.js"),
        ),
    ];
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let host = Services::new();
        let policy = Policy::default();
        let realm = Realm::new(&host, &policy);
        let loader = Loader {
            shared: true,
            ..Loader::default()
        };
        script(&realm, include_str!("cases/shared_graph_snapshots_3.js"));
        run(pin!(realm.execute_module(ModuleKey(1), &registry, &loader))).unwrap();
        script(&realm, include_str!("cases/shared_graph_snapshots_4.js"));
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let copy = run(pin!(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut image.input()
        )))
        .unwrap();
        for r in [&realm, &copy] {
            loader.deny.store(true, Relaxed);
            assert!(matches!(
                run_load(r, &registry, &loader),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            loader.deny.store(false, Relaxed);
            let wrong = [program(
                Goal::Module,
                include_str!("cases/replacing_the_import_provider.js"),
            )];
            assert!(matches!(
                run_load(r, &wrong, &loader),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
            drain(r, &registry, &loader);
            assert_eq!(
                script(r, include_str!("cases/shared_graph_snapshots_5.js")),
                Value::Boolean(true)
            );
        }
    }
}

/// A static request and a later dynamic request with the same decoded
/// name and type must resolve to the same identity, even after restore.
/// A failed grant leaves the job available for the original resolver.
#[test]
fn granted_static_requests_retain_their_identity() {
    let host = Services::new();
    let policy = Policy::default();
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/granted_static_requests_retain_their_identity.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/granted_static_requests_retain_their_identity_2.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/granted_static_requests_retain_their_identity_3.js"),
        ),
    ];
    let realm = Realm::new(&host, &policy);
    script(&realm, include_str!("cases/shared_graph_snapshots_3.js"));
    for _ in 0..2 {
        run(pin!(realm.execute_module(ModuleKey(2), &registry, &loader))).unwrap();
    }
    let mut image = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut image).unwrap();
    let copy = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    for r in [&realm, &copy] {
        let no_identity = Loader::default();
        assert!(matches!(
            run_load(r, &registry, &no_identity),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(no_identity.calls.load(Relaxed), 1);
        drain(r, &registry, &loader);
        assert_eq!(
            script(
                r,
                include_str!("cases/granted_static_requests_retain_their_identity_4.js")
            ),
            Value::Boolean(true)
        );
    }
    assert_eq!(loader.calls.load(Relaxed), 4);
}

/// A shared synchronous failure survives a checkpoint. A new importer
/// gets the original thrown object and cannot restart the failed body.
#[test]
fn failed_shared_modules_keep_the_reason() {
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/failed_shared_modules_keep_the_reason.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/failed_shared_modules_keep_the_reason_2.js"),
        ),
    ];
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let token = script_value(
        &realm,
        include_str!("cases/failed_shared_modules_keep_the_reason_3.js"),
    );
    let token = realm.retain_object(token.object().unwrap()).unwrap();
    assert!(
        matches!(run(pin!(realm.execute_module(ModuleKey(1), &registry, &loader))),
        Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == realm.value_handle(token.as_value()).unwrap())
    );
    let mut image = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut image).unwrap();
    let copy = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    let replay = copy
        .restored_object(checkpoint.object(token.key()).unwrap())
        .unwrap();
    for (r, token) in [(&realm, &token), (&copy, &replay)] {
        script(
            r,
            include_str!("cases/failed_shared_modules_keep_the_reason_4.js"),
        );
        drain(r, &registry, &loader);
        assert!(
            matches!(run(pin!(r.execute_module(ModuleKey(1), &registry, &loader))),
            Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == r.value_handle(token.as_value()).unwrap())
        );
        assert_eq!(
            script(
                r,
                include_str!("cases/failed_shared_modules_keep_the_reason_5.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// A dependency that already rejected stops the next import immediately.
/// Its unvisited sibling can still run once on a separate request.
#[test]
fn rejected_async_dependency_precedes_later_siblings() {
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/rejected_async_dependency_precedes_later_siblings.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/rejected_async_dependency_precedes_later_siblings_2.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/rejected_async_dependency_precedes_later_siblings_3.js"),
        ),
    ];
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let token = script_value(
        &realm,
        include_str!("cases/failed_shared_modules_keep_the_reason_3.js"),
    );
    let token = realm.retain_object(token.object().unwrap()).unwrap();
    script(
        &realm,
        include_str!("cases/rejected_async_dependency_precedes_later_siblings_4.js"),
    );
    drain(&realm, &registry, &loader);
    let mut image = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut image).unwrap();
    let copy = run(pin!(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut image.input()
    )))
    .unwrap();
    let replay = copy
        .restored_object(checkpoint.object(token.key()).unwrap())
        .unwrap();
    for (r, token) in [(&realm, &token), (&copy, &replay)] {
        assert!(matches!(
            run(pin!(r.execute_module(ModuleKey(2), &registry, &loader))),
            Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == r.value_handle(token.as_value()).unwrap()
        ));
        assert_eq!(
            script(
                r,
                include_str!("cases/failed_shared_modules_keep_the_reason_5.js")
            ),
            Value::Boolean(true)
        );
        for _ in 0..2 {
            run(pin!(r.execute_module(ModuleKey(1), &registry, &loader))).unwrap();
        }
        assert_eq!(
            script(
                r,
                include_str!("cases/rejected_async_dependency_precedes_later_siblings_5.js")
            ),
            Value::Number(11.0)
        );
    }
}

/// Scanning a referrer's exports is interruptible even when the dynamic
/// request has no static match and the host ultimately denies it.
#[test]
fn funded_referrer_search() {
    let mut source = String::from(include_str!("cases/funded_referrer_search.js"));
    for i in 0..256 {
        source.push_str(&format!(
            include_str!("cases/funded_referrer_search.js.in"),
            i = i
        ));
    }
    let registry = [program(Goal::Module, &source)];
    let host = Services::new();
    let loader = Loader::default();
    loader.deny.store(true, Relaxed);
    let mut policy = Policy::default();
    let original = Realm::new(&host, &policy);
    run(pin!(original.execute_module(
        ModuleKey(0),
        &registry,
        &loader
    )))
    .unwrap();
    let mut image = Output::new(Encoding::Varint);
    let saved = original.snapshot(&mut image).unwrap();
    policy.set(
        Resource::Fuel,
        Limit::Finite(original.used(Resource::Fuel).unwrap()),
    );
    let live = run(pin!(Realm::restore(
        &host,
        &policy,
        &saved,
        &mut image.input()
    )))
    .unwrap();
    let mut job = pin!(live.run_next_module_job(&registry, &loader));
    let mut cx = Context::from_waker(Waker::noop());
    let mut peak = 0;
    loop {
        host.checks.store(0, Relaxed);
        let result = job.as_mut().poll(&mut cx);
        peak = peak.max(host.checks.load(Relaxed));
        if let Poll::Ready(done) = result {
            assert!(matches!(
                done,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            break;
        }
        assert_eq!(loader.calls.load(Relaxed), 0);
        let ticket = host.pump.request().unwrap();
        assert_eq!(ticket.request().resource(), Resource::Fuel);
        ticket.grant_minimum().unwrap();
    }
    assert_eq!(loader.calls.load(Relaxed), 1);
    assert!(peak < 128, "peak: {peak}");
}

/// Every instance creates a distinct `import.meta` even for identical source.
#[test]
fn metadata_restore_work() {
    module_growth(Goal::Module, include_str!("cases/metadata_restore_work.js"));
}

/// Loading the same specifier from different scripts records separate outcomes.
#[test]
fn history_restore_work() {
    module_growth(
        Goal::Script,
        include_str!("cases/restore_requires_a_fresh_grant.js"),
    );
}

fn module_growth(goal: Goal, source: &str) {
    let entry = program(goal, source);
    let registry = [program(
        Goal::Module,
        include_str!("cases/cached_grants_preserve_dependency_aliases_2.js"),
    )];
    let loader = Loader::default();
    let policy = Policy::permissive();
    let [base, small, large] = [0, 512, 1024].map(|n| {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        script(&realm, include_str!("cases/module_growth.js"));
        for _ in 0..n {
            run(pin!(realm.execute(&entry))).unwrap();
            if goal == Goal::Script {
                drain(&realm, &registry, &loader);
            }
        }
        let mut image = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut image).unwrap();
        host.checks.store(0, Relaxed);
        let restored = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut image.input()
        )))
        .unwrap();
        let checks = host.checks.load(Relaxed);
        compare(&realm, &restored, Encoding::Fixed);
        assert_eq!(
            script(
                &restored,
                include_str!("cases/rejected_async_dependency_precedes_later_siblings_5.js")
            ),
            Value::Number(f64::from(n))
        );
        checks
    });
    // Exclude the cost of the intrinsics. Doubling the number of records
    // allows for index growth, but not a scan of each preceding program.
    assert!(
        2 * (large - base) <= 5 * (small - base),
        "base: {base}, small: {small}, large: {large}"
    );
}

/// Dropping a partial registration refunds its storage and permits a retry.
/// Abandoning a visit or refusing its paired completion leaves the same
/// linked module eligible for a first visit, with no published reverse index.
#[test]
fn uncommitted_visit_leaves_the_graph_linked() {
    check_registration(&Policy::permissive(), None);
}

/// The provider's writable view can clear a stop raised by its readable view.
#[test]
fn module_append_latches_a_provider_stop() {
    for policy in [Policy::default(), Policy::permissive()] {
        check_registration(&policy, Some(StopAt::Append));
    }
}

#[test]
fn module_visit_latches_a_provider_stop_before_publishing_the_program() {
    for policy in [Policy::default(), Policy::permissive()] {
        check_registration(&policy, Some(StopAt::Visit));
    }
}

#[test]
fn module_completion_latches_a_provider_stop_before_retiring_the_entry() {
    for policy in [Policy::default(), Policy::permissive()] {
        check_registration(&policy, Some(StopAt::Finish));
    }
}

fn check_registration(policy: &Policy, stop: Option<StopAt>) {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::{FreshPromise, Heap, OwnedHeap};
    use jillclimb_module_graph::{DependencyEdges, Graph};
    use jillclimb_module_state::{Modules, Outcome};
    use jillclimb_programs::Programs;

    let host = Services::new();
    let loader = Loader {
        shared: stop == Some(StopAt::Visit),
        ..Loader::default()
    };
    let root = ModuleKey(0);
    let sources = [
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked_2.js"),
        ),
    ];
    let mut budget = Budget::new(policy);
    let mut env = Environments::<Services>::new();
    let mut programs = Programs::new();
    let mut storage = if loader.shared {
        run(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap()
    } else {
        OwnedHeap::new()
    };
    let heap: &mut Heap<Services> = &mut storage;
    let mut scratch = jillclimb_module_graph::Scratch::empty();
    let evaluation = run(Graph::Entry(root, &sources, &loader).link(
        &host,
        &mut budget,
        &mut env,
        &mut programs,
        &mut scratch,
        async move |_| Ok(heap),
    ))
    .unwrap_or_else(|_| panic!("module link failed"));
    let mut other = Budget::new(&Policy::permissive());
    let mut foreign = Modules::new();
    assert!(matches!(
        run(foreign.register(&host, &mut other, &programs, &evaluation)),
        Err(Fault::InvalidState)
    ));
    // An empty edge table still borrows a funded source registry, even
    // when a later edge query supplies a different payer.
    assert!(matches!(
        foreign.retained_edges(&programs, &other),
        Err(Fault::InvalidState)
    ));
    let empty = foreign.retained_edges(&programs, &budget).unwrap();
    assert!(matches!(
        empty.edge(&host, &mut other, evaluation.entry().code(), 0),
        Err(Fault::InvalidState)
    ));
    // An unfunded scheduler and heap must not borrow a peer's scope
    // through an otherwise matching local module number.
    assert!(matches!(
        foreign.prior(
            &host,
            &mut other,
            evaluation.entry().code(),
            &OwnedHeap::new(),
            &env,
            false
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::MemoryBytes), 0);
    assert_eq!(other.used(Resource::Fuel), 0);
    let mut modules = Modules::new();
    let before = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    if stop == Some(StopAt::Append) {
        // The storage grant and the prefix copy each take one writable view.
        STOP_ON_READ.set(Some(2));
        let result = run(modules.register(&host, &mut budget, &programs, &evaluation));
        STOP_ON_READ.set(None);
        STOPPED.set(false);
        assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert!(budget.used(Resource::Fuel) > fuel);
        assert!(matches!(
            run(modules.register(&host, &mut budget, &programs, &evaluation)),
            Err(Fault::Cancelled)
        ));
        return;
    }
    host.pause_edges.store(true, Relaxed);
    {
        let mut registration = pin!(modules.register(&host, &mut budget, &programs, &evaluation));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(registration.as_mut().poll(&mut cx).is_pending());
    }
    assert!(budget.used(Resource::Fuel) > fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), before);
    run(modules.register(&host, &mut budget, &programs, &evaluation)).unwrap();
    let code = evaluation.cycle::<Diagnostic>(ModuleKey(1)).unwrap();
    // Saved edge checks cannot use a peer's fuel, even after a valid admission.
    let parent = evaluation.entry().code();
    let scope = evaluation.entry().scope();
    assert!(matches!(
        modules.retained_edges(&programs, &other),
        Err(Fault::InvalidState)
    ));
    let edges = modules.retained_edges(&programs, &budget).unwrap();
    assert!(matches!(
        edges.edge(&host, &mut other, parent, 0),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), 0);
    assert_eq!(
        edges.edge(&host, &mut budget, parent, 0).unwrap(),
        Some(code)
    );
    if stop == Some(StopAt::Visit) {
        let visit = modules
            .begin(&host, &mut budget, code, code, true)
            .unwrap()
            .unwrap();
        // Skip the lookup. Stop immediately before the paired writable view.
        STOP_AFTER.set(Some(1));
        let result = visit.started(&host, &mut budget, &mut programs, Outcome::Done);
        STOPPED.set(false);
        let published = programs.shared(code).unwrap().unwrap().outcome().is_some();
        assert!(
            matches!(result, Err(Fault::Cancelled)),
            "{result:?}, published {published}"
        );
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert!(!published);
        return;
    }
    let mut damaged = Modules::new();
    run(damaged.register(&host, &mut budget, &programs, &evaluation)).unwrap();
    // A reordered write view must not redirect a paired completion.
    let visit = damaged
        .begin(&host, &mut budget, code, code, true)
        .unwrap()
        .unwrap();
    SWAP_ROWS.set(true);
    let attempt = visit.started(&host, &mut budget, &mut programs, Outcome::Done);
    assert!(
        matches!(attempt, Err(Fault::InvalidState)),
        "redirected {attempt:?}"
    );
    scratch.finish::<Diagnostic>(&mut budget).unwrap();
    assert!(matches!(
        modules.begin(&host, &mut other, code, code, true),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), 0);
    assert!(
        modules
            .begin(&host, &mut budget, code, code, true)
            .unwrap()
            .is_some()
    );
    let visit = modules
        .begin(&host, &mut budget, code, code, true)
        .unwrap()
        .unwrap();
    assert!(matches!(
        visit.started(&host, &mut budget, &mut Programs::new(), Outcome::Done),
        Err(Fault::InvalidState)
    ));
    // The same payer and identical program numbers still do not confer
    // permission to publish a result to a different program table.
    let mut unrelated = Programs::new();
    for source in &sources {
        run(unrelated.retain(&host, &mut budget, source)).unwrap();
    }
    // Identical retained code IDs and the same account cannot replace the edge registry.
    assert!(matches!(
        modules.retained_edges(&unrelated, &budget),
        Err(Fault::InvalidState)
    ));
    unrelated
        .share(
            &host,
            &mut budget,
            code,
            jillclimb::ModuleIdentity(7),
            jillclimb::ObjectId::new(0),
        )
        .unwrap();
    let visit = modules
        .begin(&host, &mut budget, code, code, true)
        .unwrap()
        .unwrap();
    let attempt = visit.started(&host, &mut budget, &mut unrelated, Outcome::Done);
    assert!(unrelated.shared(code).unwrap().unwrap().outcome().is_none());
    assert!(matches!(attempt, Err(Fault::InvalidState)));
    let visit = modules
        .begin(&host, &mut budget, code, code, true)
        .unwrap()
        .unwrap();
    assert_eq!(
        visit
            .started(&host, &mut budget, &mut programs, Outcome::Done)
            .unwrap(),
        Ok(Value::Undefined)
    );
    assert!(
        modules
            .begin(&host, &mut budget, code, code, true)
            .unwrap()
            .is_none()
    );
    // A peer's settled promise at the same index must not retire a running entry.
    run(storage.reserve(&host, &mut budget, 1, 0)).unwrap();
    let state = if stop == Some(StopAt::Finish) {
        FreshPromise::Completed(Ok(()))
    } else {
        FreshPromise::Pending
    };
    let pending = storage
        .create_promise(&host, &mut budget, state, None)
        .unwrap();
    let mut peer = OwnedHeap::<Services>::new();
    for _ in 0..=pending.index() {
        run(peer.reserve(&host, &mut other, 1, 0)).unwrap();
        peer.create_promise(&host, &mut other, FreshPromise::Completed(Ok(())), None)
            .unwrap();
    }
    env.start_module(&host, &mut budget, scope, parent.0, pending)
        .unwrap();
    let visit = modules
        .begin(&host, &mut budget, parent, parent, false)
        .unwrap()
        .unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        visit.dependencies(&host, &mut budget, &peer, &env),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let _ = visit
        .started(&host, &mut budget, &mut programs, Outcome::Running(pending))
        .unwrap();
    let mut scan = modules.scan();
    let active = scan.next(&host, &mut budget).unwrap().unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        active.advance(&host, &mut budget, &mut peer, &env),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let mut scan = modules.scan();
    let active = scan.next(&host, &mut budget).unwrap().unwrap();
    if stop == Some(StopAt::Finish) {
        // Skip the lookup of the pending header.
        STOP_AFTER.set(Some(1));
        let result = active.advance(&host, &mut budget, &mut storage, &env);
        STOPPED.set(false);
        let cancelled = matches!(result, Err(Fault::Cancelled));
        let retired = modules.nested_jobs().is_some();
        assert!(cancelled, "entry retired {retired}");
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert!(!retired);
        return;
    }
    active
        .advance(&host, &mut budget, &mut storage, &env)
        .unwrap();
    assert!(modules.scan().next(&host, &mut budget).unwrap().is_some());
}

/// Registering newer code first cannot hide its header from binary search.
#[test]
fn reordered_registration_preserves_lookup() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::{Heap, OwnedHeap};
    use jillclimb_module_graph::{Graph, Scratch};
    use jillclimb_module_state::Modules;
    use jillclimb_programs::Programs;

    let host = Services::new();
    let loader = Loader::default();
    let sources = [
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked_2.js"),
        ),
    ];
    let mut budget = Budget::new(&Policy::permissive());
    let mut env = Environments::<Services>::new();
    let mut programs = Programs::new();
    let mut storage = OwnedHeap::new();
    let mut scratch = [Scratch::empty(), Scratch::empty()];
    let mut evaluations = Vec::new();
    for temp in &mut scratch {
        let heap: &mut Heap<Services> = &mut storage;
        evaluations.push(
            run(Graph::Entry(ModuleKey(0), &sources, &loader).link(
                &host,
                &mut budget,
                &mut env,
                &mut programs,
                temp,
                async move |_| Ok(heap),
            ))
            .unwrap_or_else(|_| panic!("module link failed")),
        );
    }
    let mut modules = Modules::new();
    run(modules.register(&host, &mut budget, &programs, &evaluations[1])).unwrap();
    let before = budget.used(Resource::MemoryBytes);
    let result = run(modules.register(&host, &mut budget, &programs, &evaluations[0]));
    let code = evaluations[1].entry().code();
    let found = modules.begin(&host, &mut budget, code, code, true);
    assert!(
        matches!(found, Ok(Some(_))),
        "registration {result:?} hid previously registered code"
    );
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::MemoryBytes), before);
}

/// A new, unregistered graph cannot turn a cached import into a leaf.
#[test]
fn missing_saved_edges_cannot_authorize_a_cached_wrapper() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::Heap;
    use jillclimb_module_graph::{GrantedRoot, Graph, ImportSite, LinkError, Lookup, Scratch};
    use jillclimb_module_state::{Modules, Outcome};
    use jillclimb_programs::Programs;

    let host = Services::new();
    let root = ModuleKey(0);
    let leaf = ModuleKey(1);
    let mut loader = Loader {
        shared: true,
        other: Some(ModuleResolution::Module(leaf)),
        ..Loader::default()
    };
    let sources = [
        program(
            Goal::Module,
            include_str!("cases/missing_saved_edges_cannot_authorize_a_cached_wrapper.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/missing_saved_edges_cannot_authorize_a_cached_wrapper_2.js"),
        ),
    ];
    let mut budget = Budget::new(&Policy::permissive());
    let mut env = Environments::<Services>::new();
    let mut programs = Programs::new();
    let mut storage = run(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let heap: &mut Heap<Services> = &mut storage;
    let mut scratch = Scratch::empty();
    let evaluation = run(Graph::Entry(root, &sources, &loader).link(
        &host,
        &mut budget,
        &mut env,
        &mut programs,
        &mut scratch,
        async move |_| Ok(heap),
    ))
    .unwrap_or_else(|_| panic!("module link failed"));
    let mut modules = Modules::new();
    run(modules.register(&host, &mut budget, &programs, &evaluation)).unwrap();
    let parent = evaluation.entry().code();
    for key in [leaf, root] {
        let code = evaluation.cycle::<Diagnostic>(key).unwrap();
        let visit = modules
            .begin(&host, &mut budget, code, code, key != root)
            .unwrap()
            .unwrap();
        visit
            .started(&host, &mut budget, &mut programs, Outcome::Done)
            .unwrap()
            .unwrap();
    }
    scratch.finish::<Diagnostic>(&mut budget).unwrap();

    let specifier = "dep".encode_utf16().collect::<Vec<_>>();
    run(storage.reserve(&host, &mut budget, 1, specifier.len())).unwrap();
    let name = storage
        .intern(&host, &mut budget, &specifier)
        .unwrap()
        .into();
    let mut cached = |saved: &Modules<Services>, grant: bool| {
        loader.other = grant.then_some(ModuleResolution::Module(leaf));
        let request = ImportSite::new(&programs, &storage, &budget, parent, name)?;
        let edges = saved.retained_edges(&programs, &budget)?;
        let root = run(GrantedRoot::resolve(
            &host,
            &mut budget,
            &sources,
            &loader,
            request,
        ))?;
        run(root.lookup(&edges)).map(|result| matches!(result, Lookup::Cached(_)))
    };
    assert!(matches!(
        cached(&modules, false),
        Err(LinkError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    let missing = cached(&Modules::new(), false);
    assert!(
        matches!(missing, Err(LinkError::Fault(Fault::InvalidState))),
        "missing edges yielded cached={}",
        matches!(missing, Ok(true))
    );
    assert!(matches!(cached(&modules, true), Ok(true)));
}

/// A shared payer does not let two module graphs exchange heaps or scopes.
#[test]
fn scheduling_requires_the_linked_stores() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::Heap;
    use jillclimb_module_graph::{Graph, Scratch};
    use jillclimb_module_state::{Modules, Outcome, Prior, Release, defer};
    use jillclimb_programs::Programs;

    let host = Services::new();
    let loader = Loader::default();
    let sources = [
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked_2.js"),
        ),
    ];
    let link = |budget: &mut Budget| {
        let mut env = Environments::<Services>::new();
        let mut programs = Programs::new();
        let mut storage = run(jillclimb_bootstrap::initialize(&host, budget)).unwrap();
        let heap: &mut Heap<Services> = &mut storage;
        let mut scratch = Scratch::empty();
        let evaluation = run(Graph::Entry(ModuleKey(0), &sources, &loader).link(
            &host,
            budget,
            &mut env,
            &mut programs,
            &mut scratch,
            async move |_| Ok(heap),
        ))
        .unwrap_or_else(|_| panic!("module link failed"));
        let mut modules = Modules::new();
        run(modules.register(&host, budget, &programs, &evaluation)).unwrap();
        let entry = evaluation.entry();
        scratch.finish::<Diagnostic>(budget).unwrap();
        (storage, env, programs, modules, entry)
    };
    let mut budget = Budget::new(&Policy::permissive());
    let (mut heap, mut env, mut programs, mut modules, entry) = link(&mut budget);
    let (mut peer, mut scopes, other_programs, other, same) = link(&mut budget);
    let code = entry.code();
    assert_eq!(code, same.code());
    let before = budget.used(Resource::Fuel);
    assert!(matches!(
        jillclimb_module_graph::ModuleStores::link(&budget, &other_programs, &mut heap, &mut env),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), before);
    // Deferring on the peer must not install its Promise index in this scope.
    let slots = peer.slot_count().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        run(defer(&host, &mut budget, &mut peer, &mut env, entry)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.slot_count().unwrap(), slots);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::Fuel), before);
    let promise = run(defer(&host, &mut budget, &mut peer, &mut scopes, same)).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let slots = peer.slot_count().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        run(defer(&host, &mut budget, &mut peer, &mut scopes, same)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.slot_count().unwrap(), slots);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert!(matches!(
        modules.prior(&host, &mut budget, code, &heap, &scopes, false),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        other.prior(&host, &mut budget, code, &heap, &scopes, false),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(matches!(
        modules.prior(&host, &mut budget, code, &heap, &env, false),
        Ok(Prior::Return(None))
    ));
    assert!(matches!(
        other.prior(&host, &mut budget, code, &peer, &scopes, false),
        Ok(Prior::Return(Some(id))) if id == promise
    ));

    // Both heaps now contain live promises at the same address.
    let local = run(defer(&host, &mut budget, &mut heap, &mut env, entry)).unwrap();
    assert_eq!(local, promise);
    let visit = modules
        .begin(&host, &mut budget, code, code, false)
        .unwrap()
        .unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        visit.dependencies(&host, &mut budget, &heap, &scopes),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(matches!(
        visit.dependencies(&host, &mut budget, &heap, &env),
        Ok(jillclimb_module_state::Readiness::Ready)
    ));
    assert_eq!(
        visit
            .started(&host, &mut budget, &mut programs, Outcome::Running(local))
            .unwrap(),
        Ok(Value::Object(local))
    );
    let mut scan = modules.scan();
    let active = scan.next(&host, &mut budget).unwrap().unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        active.advance(&host, &mut budget, &mut peer, &env),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let mut scan = modules.scan();
    let active = scan.next(&host, &mut budget).unwrap().unwrap();
    assert!(matches!(
        active.advance(&host, &mut budget, &mut heap, &env),
        Ok(Release::Continue)
    ));
}

/// Equal slots on heaps funded by one payer cannot relabel a queued import.
#[test]
fn inspect_import_on_its_own_heap() {
    use jillclimb::Budget;
    use jillclimb_heap::OwnedHeap;
    use jillclimb_import_permission::ImportGrant;
    use jillclimb_jobs::OwnedJobs;
    use jillclimb_module_state::{pending, request};
    use jillclimb_programs::Programs;

    let host = Services::new();
    let grant = ImportGrant::sample(&host);
    let mut budget = Budget::new(&Policy::permissive());
    let mut programs = Programs::new();
    let code = run(programs.retain(
        &host,
        &mut budget,
        &program(
            Goal::Script,
            include_str!("cases/inspect_import_on_its_own_heap.js"),
        ),
    ))
    .unwrap();
    let mut queued = |name: &[u16]| {
        let mut heap = OwnedHeap::<Services>::new();
        let mut jobs = OwnedJobs::new();
        run(heap.reserve(&host, &mut budget, 2, name.len())).unwrap();
        run(jobs.reserve(&host, &mut budget)).unwrap();
        programs.link_heap(&budget, &mut heap).unwrap();
        let id = heap.intern(&host, &mut budget, name).unwrap();
        let shell = heap
            .create_import_shell(&host, &mut budget, None, Some(code.0))
            .unwrap();
        let prepared = shell.prepare(&heap, id.into()).unwrap();
        heap.enqueue_import(&host, &mut budget, &mut jobs, prepared)
            .unwrap();
        (heap, jobs)
    };
    let original = b"aa".map(u16::from);
    let (heap, jobs) = queued(&original);
    let (peer, peer_jobs) = queued(&b"bb".map(u16::from));
    let head = pending(&jobs, grant.as_ref()).unwrap().unwrap();
    let other = pending(&peer_jobs, grant.as_ref()).unwrap().unwrap();
    assert_eq!(head.import(), other.import());
    // Even the right heap and queue cannot grant a colliding source index
    // in a different program table funded by the very same account.
    let mut other = Programs::new();
    assert_eq!(
        run(other.retain(
            &host,
            &mut budget,
            &program(
                Goal::Script,
                include_str!("cases/inspect_import_on_its_own_heap_2.js")
            )
        ))
        .unwrap(),
        code
    );
    let fuel = budget.used(Resource::Fuel);
    let memory = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        request(&other, &heap, &budget, &head),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        request(&programs, &peer, &budget, &head),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        request(&programs, &heap, &budget, &head)
            .unwrap()
            .specifier(),
        original
    );
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
}

/// Identical numeric module and namespace IDs cannot transfer a dynamic
/// cache decision to a second realm, even if both spend the same budget.
#[test]
fn import_dispatch_stays_in_its_program_registry() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::Heap;
    use jillclimb_module_graph::{GrantedRoot, Graph, ImportSite, LinkError, Lookup, Scratch};
    use jillclimb_module_state::{Modules, Outcome};
    use jillclimb_programs::Programs;

    let host = Services::new();
    let shared = Loader {
        shared: true,
        ..Loader::default()
    };
    let unshared = Loader::default();
    let sources = [program(
        Goal::Module,
        include_str!("cases/cached_import_rechecks_transitive_grants_2.js"),
    )];
    let mut budget = Budget::new(&Policy::permissive());
    let mut link = || {
        let mut env = Environments::<Services>::new();
        let mut programs = Programs::new();
        let mut storage = run(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        let heap: &mut Heap<Services> = &mut storage;
        let mut scratch = Scratch::empty();
        let evaluation = run(Graph::Entry(ModuleKey(0), &sources, &shared).link(
            &host,
            &mut budget,
            &mut env,
            &mut programs,
            &mut scratch,
            async move |_| Ok(heap),
        ))
        .unwrap_or_else(|_| panic!("module link failed"));
        let mut modules = Modules::new();
        run(modules.register(&host, &mut budget, &programs, &evaluation)).unwrap();
        let code = evaluation.entry().code();
        modules
            .begin(&host, &mut budget, code, code, false)
            .unwrap()
            .unwrap()
            .started(&host, &mut budget, &mut programs, Outcome::Done)
            .unwrap()
            .unwrap();
        scratch.finish::<Diagnostic>(&mut budget).unwrap();
        (storage, env, programs, modules, code)
    };
    let (mut home, mut scopes, mut programs, modules, code) = link();
    let (mut peer, mut other_scopes, mut other, other_modules, same) = link();
    assert_eq!(code, same);
    let specifier = "dep".encode_utf16().collect::<Vec<_>>();
    // An incorrect payer cannot call the loader on behalf of this registry.
    run(home.reserve(&host, &mut budget, 1, specifier.len())).unwrap();
    let name = home.intern(&host, &mut budget, &specifier).unwrap().into();
    let site = ImportSite::new(&programs, &home, &budget, code, name).unwrap();
    let mut unfunded = Budget::new(&Policy::permissive());
    assert!(matches!(
        run(GrantedRoot::resolve(
            &host,
            &mut unfunded,
            &sources,
            &shared,
            site
        )),
        Err(LinkError::Fault(Fault::InvalidState))
    ));
    assert_eq!(shared.calls.load(Relaxed), 0);
    // A sibling can use this exact registry and payer. Its own valid
    // queue must not authorize a cache hit on the installed graph.
    {
        let mut sibling = jillclimb_heap::OwnedHeap::<Services>::new();
        let mut jobs = jillclimb_jobs::OwnedJobs::new();
        run(sibling.reserve(&host, &mut budget, 2, specifier.len())).unwrap();
        run(jobs.reserve(&host, &mut budget)).unwrap();
        programs.link_heap(&budget, &mut sibling).unwrap();
        let id = sibling.intern(&host, &mut budget, &specifier).unwrap();
        let shell = sibling
            .create_import_shell(&host, &mut budget, None, Some(code.0))
            .unwrap();
        let prepared = shell.prepare(&sibling, id.into()).unwrap();
        sibling
            .enqueue_import(&host, &mut budget, &mut jobs, prepared)
            .unwrap();
        let permission = jillclimb_import_permission::ImportGrant::sample(&host);
        let pending = jillclimb_module_state::pending(&jobs, permission.as_ref())
            .unwrap()
            .unwrap();
        let import = pending.import();
        let edges = modules.retained_edges(&programs, &budget).unwrap();
        let fuel = budget.used(Resource::Fuel);
        assert!(matches!(
            run(edges.authorize(&host, &mut budget, &sources, &shared, &sibling, pending)),
            Err(LinkError::Fault(Fault::InvalidState))
        ));
        assert_eq!(shared.calls.load(Relaxed), 0);
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(
            jobs.peek().unwrap(),
            Some(jillclimb_jobs::Job::Import(import))
        );
    }
    // A valid resolution cannot be looked up in the other registry.
    let site = ImportSite::new(&programs, &home, &budget, code, name).unwrap();
    let edges = other_modules.retained_edges(&other, &budget).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let grant = run(GrantedRoot::resolve(
        &host,
        &mut budget,
        &sources,
        &shared,
        site,
    ))
    .unwrap_or_else(|_| panic!("resolution failed"));
    assert!(matches!(
        run(grant.lookup(&edges)),
        Err(LinkError::Fault(Fault::InvalidState))
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    for (loader, foreign) in [
        (&shared, true),
        (&shared, false),
        (&unshared, true),
        (&unshared, false),
    ] {
        let site = ImportSite::new(&programs, &home, &budget, code, name).unwrap();
        let edges = modules.retained_edges(&programs, &budget).unwrap();
        let grant = run(GrantedRoot::resolve(
            &host,
            &mut budget,
            &sources,
            loader,
            site,
        ))
        .unwrap_or_else(|_| panic!("resolution failed"));
        let hit = run(grant.lookup(&edges)).unwrap_or_else(|_| panic!("lookup failed"));
        let fuel = budget.used(Resource::Fuel);
        let bytes = budget.used(Resource::MemoryBytes);
        let (heap, env, destination) = if foreign {
            (&mut peer, &mut other_scopes, &mut other)
        } else {
            (&mut home, &mut scopes, &mut programs)
        };
        let heap: &mut Heap<Services> = heap;
        let mut scratch = Scratch::empty();
        let result = match hit {
            Lookup::Cached(load) => {
                assert!(loader.shared);
                load.into_load(&budget, heap)
                    .map(|_| ())
                    .map_err(LinkError::Fault)
            }
            Lookup::Fresh(grant) => {
                assert!(!loader.shared);
                run(Graph::Import(grant).link(
                    &host,
                    &mut budget,
                    env,
                    destination,
                    &mut scratch,
                    async move |_| Ok(heap),
                ))
                .map(|_| ())
            }
        };
        if foreign {
            assert!(
                matches!(result, Err(LinkError::Fault(Fault::InvalidState))),
                include_str!("cases/import_dispatch_stays_in_its_program_registry_2.js"),
                loader.shared
            );
            assert_eq!(budget.used(Resource::Fuel), fuel);
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        } else {
            assert!(result.is_ok());
        }
        scratch.finish::<Diagnostic>(&mut budget).unwrap();
    }

    // A host cancellation between resolution and lookup cannot be masked by a peer.
    let edges = modules.retained_edges(&programs, &budget).unwrap();
    let site = ImportSite::new(&programs, &home, &budget, code, name).unwrap();
    let grant = run(GrantedRoot::resolve(
        &host,
        &mut budget,
        &sources,
        &shared,
        site,
    ))
    .unwrap_or_else(|_| panic!("resolution failed"));
    host.cancel.store(true, Relaxed);
    assert!(matches!(
        run(grant.lookup(&edges)),
        Err(LinkError::Fault(Fault::Cancelled))
    ));
}

/// Even the first import must install in the heap that supplied the loader inputs.
#[test]
fn first_dynamic_grant_cannot_move_between_sibling_heaps() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::Heap;
    use jillclimb_module_graph::{GrantedRoot, Graph, ImportSite, LinkError, Lookup, Scratch};
    use jillclimb_module_state::Modules;
    use jillclimb_programs::Programs;

    let host = Services::new();
    let loader = Loader::default();
    let sources = [program(
        Goal::Module,
        include_str!("cases/first_dynamic_grant_cannot_move_between_sibling_heaps.js"),
    )];
    let mut budget = Budget::new(&Policy::permissive());
    let mut programs = Programs::new();
    let code = run(programs.retain(
        &host,
        &mut budget,
        &program(
            Goal::Script,
            include_str!("cases/inspect_import_on_its_own_heap.js"),
        ),
    ))
    .unwrap();
    let mut provision = |name: &[u16]| {
        let mut storage = run(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        programs.link_heap(&budget, &mut storage).unwrap();
        run(storage.reserve(&host, &mut budget, 1, name.len())).unwrap();
        let id = storage.intern(&host, &mut budget, name).unwrap();
        (storage, id)
    };
    let (mut home, id) = provision(&b"dep".map(u16::from));
    let (mut peer, same) = provision(&b"bad".map(u16::from));
    assert_eq!(id, same);
    let modules = Modules::new();
    let mut env = Environments::<Services>::new();
    let mut scratch = Scratch::empty();
    let lookup = |programs: &Programs<Services>, heap: &Heap<Services>, budget: &mut Budget| {
        let site = ImportSite::new(programs, heap, budget, code, id.into()).unwrap();
        let edges = modules.retained_edges(programs, budget).unwrap();
        let grant = run(GrantedRoot::resolve(&host, budget, &sources, &loader, site))?;
        run(grant.lookup(&edges))
    };
    let mut installed = None;
    for foreign in [true, false] {
        let Ok(Lookup::Fresh(root)) = lookup(&programs, &home, &mut budget) else {
            panic!("expected a fresh import");
        };
        let heap: &mut Heap<Services> = if foreign { &mut peer } else { &mut home };
        let before = [Resource::MemoryBytes, Resource::Modules].map(|r| budget.used(r));
        let result = run(Graph::Import(root).link(
            &host,
            &mut budget,
            &mut env,
            &mut programs,
            &mut scratch,
            async move |_| Ok(heap),
        ));
        if foreign {
            assert!(
                matches!(result, Err(LinkError::Fault(Fault::InvalidState))),
                include_str!("cases/first_dynamic_grant_cannot_move_between_sibling_heaps_2.js"),
                result.is_ok()
            );
            assert_eq!(
                before,
                [Resource::MemoryBytes, Resource::Modules].map(|r| budget.used(r))
            );
        } else {
            installed = Some(
                result
                    .unwrap_or_else(|_| panic!("retry failed"))
                    .entry()
                    .code(),
            );
        }
        scratch.finish::<Diagnostic>(&mut budget).unwrap();
    }
    // A cached string exception also resolves at the sibling's index.
    // Neither a sibling request nor a sibling consumer can reuse this grant.
    let reason = Value::String(id);
    programs
        .record_load(
            &host,
            &mut budget,
            installed.unwrap(),
            code,
            id,
            Err(reason),
        )
        .unwrap();
    assert!(matches!(
        ImportSite::new(&programs, &peer, &budget, code, same.into()),
        Err(Fault::InvalidState)
    ));
    for foreign in [true, false] {
        let Ok(Lookup::Cached(hit)) = lookup(&programs, &home, &mut budget) else {
            panic!("expected a cached import");
        };
        let result = hit.into_load(&budget, if foreign { &peer } else { &home });
        if foreign {
            assert!(matches!(result, Err(Fault::InvalidState)));
        } else {
            assert_eq!(result.unwrap().result(), Err(reason));
        }
    }
}

#[test]
fn foreign_collection_cannot_redirect_a_retained_import() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_gc::{Gc, GcSlot, Space};
    use jillclimb_heap::{Heap, OwnedHeap};
    use jillclimb_module_graph::{DependencyEdges, Graph};
    use jillclimb_module_state::Modules;
    use jillclimb_programs::Programs;

    let host = Services::new();
    let loader = Loader::default();
    let root = ModuleKey(0);
    let sources = [
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked.js"),
        ),
        program(
            Goal::Module,
            include_str!("cases/uncommitted_visit_leaves_the_graph_linked_2.js"),
        ),
    ];
    let mut budget = Budget::new(&Policy::permissive());
    let mut env = Environments::<Services>::new();
    let mut programs = Programs::new();
    // Omitting the leading script from a plan shifts both live module IDs.
    let script = program(Goal::Script, include_str!("cases/empty.js"));
    run(programs.retain(&host, &mut budget, &script)).unwrap();
    let mut storage = OwnedHeap::new();
    let heap: &mut Heap<Services> = &mut storage;
    let mut scratch = jillclimb_module_graph::Scratch::empty();
    let evaluation = run(Graph::Entry(root, &sources, &loader).link(
        &host,
        &mut budget,
        &mut env,
        &mut programs,
        &mut scratch,
        async move |_| Ok(heap),
    ))
    .unwrap_or_else(|_| panic!("module link failed"));
    let mut modules = Modules::new();
    run(modules.register(&host, &mut budget, &programs, &evaluation)).unwrap();
    let code = evaluation.cycle::<Diagnostic>(ModuleKey(1)).unwrap();
    let parent = evaluation.entry().code();
    let count = programs.gc_len().unwrap();
    let mut slots = vec![GcSlot::default(); count];
    let mut gc = Gc::new(&mut slots, [0, 0, count, 0, 0, 0, 0, 0], &|| false).unwrap();
    gc.index(Space::Program, parent.0).unwrap();
    gc.index(Space::Program, code.0).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    assert!(matches!(
        modules.gc_roots(&mut programs, &mut gc, &mut budget),
        Err(Fault::InvalidState)
    ));
    let mut bound = vec![GcSlot::default(); count];
    let mut claimed = Gc::new(&mut bound, [0, 0, count, 0, 0, 0, 0, 0], &|| false).unwrap();
    let _key = claimed.bind(Space::Program, count).unwrap();
    let work = claimed.work();
    assert!(matches!(
        modules.gc_roots(&mut programs, &mut claimed, &mut budget),
        Err(Fault::InvalidState)
    ));
    assert_eq!(claimed.work(), work);
    assert!(claimed.pop().unwrap().is_none());
    let mut working = vec![GcSlot::default(); count];
    let mut marking = Gc::new(&mut working, [0, 0, count, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut peer = Programs::new();
    for source in [&script, &sources[0], &sources[1]] {
        run(peer.retain(&host, &mut budget, source)).unwrap();
    }
    assert!(matches!(
        modules.gc_roots(&mut peer, &mut marking, &mut budget),
        Err(Fault::InvalidState)
    ));
    let trace = modules
        .gc_roots(&mut programs, &mut marking, &mut budget)
        .unwrap();
    let before = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        trace.compact(&mut gc, &mut budget),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), before);
    assert_eq!(programs.gc_len().unwrap(), count);
    let edges = modules.retained_edges(&programs, &budget).unwrap();
    assert_eq!(
        edges.edge(&host, &mut budget, parent, 0).unwrap(),
        Some(code)
    );

    // The host may expose the same allocation with reordered rows.
    // Refuse them before committing the collection or moving a program.
    let mut fresh = Gc::new(&mut slots, [0, 0, count, 0, 0, 0, 0, 0], &|| false).unwrap();
    SWAP_ROWS.set(true);
    assert!(matches!(
        modules.gc_roots(&mut programs, &mut fresh, &mut budget),
        Err(Fault::InvalidState)
    ));
    assert_eq!(programs.gc_len().unwrap(), count);
    assert_eq!(budget.used(Resource::MemoryBytes), before);
}

/// A peer's completed dependency cannot skip a new private evaluation.
#[test]
fn checkpoint_keeps_private_evaluation() {
    use jillclimb::Budget;
    use jillclimb_environment::Environments;
    use jillclimb_heap::{Heap, OwnedHeap};
    use jillclimb_module_graph::{Graph, Scratch};
    use jillclimb_module_state::{Modules, Outcome};
    use jillclimb_programs::Programs;
    use jillclimb_snapshot::{Decoder, Encoder};

    let host = Services::new();
    let policy = Policy::default();
    let create = |text: &str| {
        let loader = Loader {
            other: Some(ModuleResolution::Module(ModuleKey(2))),
            ..Loader::default()
        };
        // An asynchronous sibling makes the scheduler retain the dependency.
        let sources = [
            program(
                Goal::Module,
                include_str!("cases/cached_grants_preserve_dependency_aliases.js"),
            ),
            program(Goal::Module, text),
            program(
                Goal::Module,
                include_str!("cases/uncommitted_visit_leaves_the_graph_linked_2.js"),
            ),
        ];
        let mut budget = Budget::new(&policy);
        let mut env = Environments::<Services>::new();
        let mut programs = Programs::new();
        let mut storage = OwnedHeap::new();
        let heap: &mut Heap<Services> = &mut storage;
        let mut scratch = Scratch::empty();
        let evaluation = run(Graph::Entry(ModuleKey(0), &sources, &loader).link(
            &host,
            &mut budget,
            &mut env,
            &mut programs,
            &mut scratch,
            async move |_| Ok(heap),
        ))
        .unwrap_or_else(|_| panic!("link failed"));
        let mut modules = Modules::new();
        run(modules.register(&host, &mut budget, &programs, &evaluation)).unwrap();
        let code = evaluation.cycle::<Diagnostic>(ModuleKey(1)).unwrap();
        scratch.finish::<Diagnostic>(&mut budget).unwrap();
        (storage, env, programs, modules, budget, code)
    };
    let (heap, env, programs, mut target, mut owner, code) = create(include_str!(
        "cases/failed_shared_modules_keep_the_reason.js"
    ));
    let (_heap, _env, mut images, mut other, mut peer, id) = create(include_str!("cases/empty.js"));
    assert_eq!(id, code);
    let done = other
        .begin(&host, &mut peer, id, id, true)
        .unwrap()
        .unwrap()
        .started(&host, &mut peer, &mut images, Outcome::Done)
        .unwrap();
    assert_eq!(done, Ok(Value::Undefined));
    assert!(
        target
            .begin(&host, &mut owner, code, code, true)
            .unwrap()
            .is_some()
    );
    let mut sink = Output::new(Encoding::Fixed);
    let mut out = Encoder::new(&host, &mut sink, &owner, 1).unwrap();
    programs.write_snapshot(&mut out).unwrap();
    heap.write_snapshot(&mut out).unwrap();
    env.write_snapshot(&mut out).unwrap();
    assert!(matches!(
        other.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    target.write_snapshot(&mut out).unwrap();
    let point = out.finish().unwrap();
    let mut source = sink.input();
    let (mut input, mut resumed) = Decoder::new(&host, &mut source, &point, &policy, 1).unwrap();
    let mut programs = run(Programs::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    let mut heap = run(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    programs
        .link_meta(&resumed, &mut input, Some(&mut heap))
        .unwrap();
    let mut env = run(Environments::<Services>::read_linked_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |_| Ok(false),
        |_, _| Ok(false),
        |link| {
            Ok(matches!(
                link,
                jillclimb_environment::SnapshotLink::Module(_)
            ))
        },
        |_, _, _| Ok(false),
    ))
    .unwrap();
    let mut modules = run(Modules::read_snapshot(
        &host,
        &mut resumed,
        &mut input,
        &programs,
        &mut heap,
        &mut env,
        |_, _| Ok(false),
    ))
    .unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    assert!(
        modules
            .begin(&host, &mut resumed, code, code, true)
            .unwrap()
            .is_some()
    );
}

fn install_bridge_stub(r: &Realm<'_, Services>) {
    run(pin!(r.install(
        None,
        "__willclimb",
        jillclimb::HostBinding::Function {
            arity: 1,
            service: ADAPTER
        }
    )))
    .unwrap();
}

/// Saved host adapters must keep private iterators inaccessible after
/// JS-only restore. Guest scripts with identical source retain `IteratorClose`.
#[test]
fn restored_adapter_sequence() {
    let source = include_str!("cases/wasm_adapter_v9.raw.js");
    let host = Services::new();
    let policy = Policy::default();
    let code = program(Goal::Script, source);
    for adapter in [false, true] {
        let mut r = Realm::new(&host, &policy);
        install_bridge_stub(&r);
        if adapter {
            run(pin!(r.install_adapter(
                jillclimb::AdapterSource::new(&code).unwrap()
            )))
            .unwrap();
        } else {
            run(pin!(r.execute(&code))).unwrap();
        }
        script(&r, include_str!("cases/legacy_adapter_setup.js"));
        for _ in 0..2 {
            let mut data = Output::new(Encoding::Fixed);
            let saved = r.snapshot(&mut data).unwrap();
            let fuel = r.used(Resource::Fuel).unwrap();
            r = run(pin!(Realm::restore(
                &host,
                &policy,
                &saved,
                &mut data.input()
            )))
            .unwrap();
            assert_eq!(r.used(Resource::Fuel).unwrap(), fuel);
            assert_eq!(
                script(&r, include_str!("cases/legacy_adapter_resume.js")),
                Value::Number(if adapter { 0.0 } else { 2.0 })
            );
        }
    }
}

/// Refuse a tagged obsolete installer if the source or compilation
/// options cannot identify the two affected instruction sites exactly.
#[test]
fn unrecognized_legacy_adapter() {
    let source = include_str!("cases/wasm_adapter_v9.raw.js");
    let host = Services::new();
    let policy = Policy::default();
    for (text, strict) in [(source.trim_end(), false), (source, true)] {
        let code = run(pin!(compile(
            &Local,
            text,
            CompileOptions {
                goal: Goal::Script,
                strict
            },
            &policy
        )))
        .unwrap();
        let r = Realm::new(&host, &policy);
        install_bridge_stub(&r);
        run(pin!(r.install_adapter(
            jillclimb::AdapterSource::new(&code).unwrap()
        )))
        .unwrap();
        let mut data = Output::new(Encoding::Fixed);
        let saved = r.snapshot(&mut data).unwrap();
        let restored = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut data.input()
        )));
        assert!(matches!(
            restored,
            Err(SnapshotError::Fault(Fault::Bytecode(
                jillclimb::bytecode::BytecodeError::Encoding
            )))
        ));
    }
}

/// Without a stable identity the repeated grant cannot be checked. Reject
/// the import, including after restore, without blocking unrelated jobs.
#[test]
fn private_static_import_rejection_drains_jobs() {
    let loader = Loader::default();
    let host = Services::new();
    let policy = Policy::default();
    let registry = [
        program(
            Goal::Module,
            include_str!("cases/private_static_dependency.js"),
        ),
        program(Goal::Module, include_str!("cases/private_static_import.js")),
    ];
    let realm = Realm::new(&host, &policy);
    run(pin!(realm.execute_module(ModuleKey(1), &registry, &loader))).unwrap();
    let mut image = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut image).unwrap();
    let restored = run(pin!(Realm::restore(
        &host,
        &policy,
        &saved,
        &mut image.input()
    )))
    .unwrap();
    for r in [&realm, &restored] {
        drain(r, &registry, &loader);
        assert_eq!(
            script(r, include_str!("cases/private_static_import_check.js")),
            Value::Boolean(true)
        );
    }
    assert_eq!(loader.calls.load(Relaxed), 0);
}

/// Namespace allocation order need not match module retention order.
/// Restore must not search the preceding heap for every reversed pair.
#[test]
fn reversed_namespace_owners_scale() {
    let loader = Loader::default();
    let policy = Policy::default();
    let leaf = include_str!("cases/private_static_dependency.js");
    let registry = [
        program(Goal::Module, leaf),
        program(Goal::Module, leaf),
        program(
            Goal::Module,
            include_str!("cases/reversed_namespace_owners.js"),
        ),
    ];
    let [base, small, large] = [0, 128, 256].map(|pairs| {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        script(&realm, include_str!("cases/module_growth.js"));
        for _ in 0..pairs {
            run(pin!(realm.execute_module(ModuleKey(2), &registry, &loader))).unwrap();
        }
        let mut image = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut image).unwrap();
        host.checks.store(0, Relaxed);
        let restored = run(pin!(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut image.input()
        )))
        .unwrap();
        let checks = host.checks.load(Relaxed);
        compare(&realm, &restored, Encoding::Fixed);
        checks
    });
    assert!(
        2 * (large - base) <= 5 * (small - base),
        "base: {base}, small: {small}, large: {large}"
    );
}

/// Grant only the outstanding minimum. Retain the same future through every
/// wait, including sizing, reserving, copying and interning a rejection.
fn funded<F>(host: &Services, task: F) -> (F::Output, usize, usize)
where
    F: Future,
{
    let mut task = pin!(task);
    let (mut fuel, mut memory) = (0, 0);
    loop {
        if let Poll::Ready(result) = jillclimb_host::poll(task.as_mut()) {
            return (result, fuel, memory);
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        match request.resource() {
            Resource::Fuel => fuel += 1,
            Resource::MemoryBytes => memory += 1,
            other => panic!("unexpected request: {other:?}"),
        }
        ticket.grant_minimum().unwrap();
    }
}

/// Two requests differ only after a long, multiline UTF-16 prefix. The
/// loader's class survives, with no second conversion, loader call or hook.
#[test]
fn request_diagnostics() {
    // Minimum memory grants can change heap growth and copy costs.
    // Compare fuel schedules with identical allocation policies.
    for small_heap in [false, true] {
        let [uninterrupted, refilled] = [false, true].map(|limited| {
            let host = Services::new();
            let loader = Loader {
                rejection: Some(ErrorKind::Range),
                ..Loader::default()
            };
            let mut policy = Policy::default();
            if limited {
                policy.set(Resource::Fuel, Limit::Finite(0));
            }
            if small_heap {
                policy.set(Resource::MemoryBytes, Limit::Finite(0));
            }
            let realm = Realm::new(&host, &policy);
            let setup = program(Goal::Script, include_str!("cases/request_diagnostics.js"));
            funded(&host, pin!(realm.execute(&setup))).0.unwrap();
            let start = realm.used(Resource::Fuel).unwrap();
            let mut waits = 0;
            let mut allocations = 0;
            for calls in 1..=2 {
                let (done, fuel, memory) = funded(
                    &host,
                    pin!(realm.run_next_module_job::<Vec<u8>, _>(&[], &loader)),
                );
                assert!(done.unwrap());
                assert_eq!(loader.calls.load(Relaxed), calls);
                if limited {
                    assert!(fuel > 4096);
                }
                waits += fuel;
                allocations += memory;
            }
            let jobs = realm.used(Resource::Fuel).unwrap() - start;
            assert_eq!(waits != 0, limited);
            assert_eq!(allocations != 0, small_heap);
            while funded(&host, pin!(realm.run_next_job())).0.unwrap() {}
            let check = program(
                Goal::Script,
                include_str!("cases/request_diagnostics_check.js"),
            );
            assert_eq!(
                funded(&host, pin!(realm.execute(&check))).0.unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(loader.calls.load(Relaxed), 2);
            eprintln!(
                "two imports: {waits} fuel waits, {allocations} memory waits, 2 calls, {jobs} fuel"
            );
            (jobs, realm.used(Resource::Fuel).unwrap())
        });
        assert_eq!(refilled, uninterrupted);
    }
}

/// Resolve through two stars with conflicting bindings. The diagnostic must
/// identify the original imported name, not the alias or either star's edge.
#[test]
fn ambiguous_import_diagnostics() {
    let host = Services::new();
    let loader = Loader {
        other: Some(ModuleResolution::Module(ModuleKey(2))),
        ..Loader::default()
    };
    for tail in ["A", "B"] {
        let realm = Realm::new(&host, &Policy::default());
        let name = format!(r"{}\n{tail}", "λ🐈".repeat(128));
        let root = format!(include_str!("cases/ambiguous_root.js.in"), name = name);
        let other = format!(include_str!("cases/ambiguous_other.js.in"), name = name);
        let graph = [
            program(Goal::Module, &root),
            program(Goal::Module, include_str!("cases/ambiguous_stars.js")),
            program(Goal::Module, &other),
        ];
        script(&realm, include_str!("cases/ambiguous_import.js"));
        // Snapshot the rejection before its catch handler runs. Neither
        // delivery may need the original graph or another loader call.
        assert!(run_load(&realm, &graph, &loader).unwrap());
        let calls = loader.calls.load(Relaxed);
        let mut image = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut image).unwrap();
        let copy = run(pin!(Realm::restore(
            &host,
            &Policy::default(),
            &saved,
            &mut image.input()
        )))
        .unwrap();
        for realm in [&realm, &copy] {
            drain(realm, &[], &loader);
            let ValueHandle::String(message) =
                script_value(realm, include_str!("cases/ambiguous_result.js"))
            else {
                panic!("expected a SyntaxError message");
            };
            let expected = format!(r#"ambiguous export "{name}" from "leaf""#);
            assert!(
                realm
                    .with_string(message, |text| text
                        .iter()
                        .copied()
                        .eq(expected.encode_utf16()))
                    .unwrap()
            );
            assert_eq!(loader.calls.load(Relaxed), calls);
        }
    }
}
