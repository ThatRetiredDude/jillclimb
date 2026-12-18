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
    ExtensionHost, Fault, FuelPump, FuelState, Goal, Host, Limit, ModuleKey, ModuleLoader,
    ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, PumpError, Realm, ReferrerId,
    Request, Resource, SnapshotError, SnapshotReader, SnapshotWriter, Value, compile, export_cache,
    import_cache,
};
use jillclimb_host::{Local, RealmSlot, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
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

// Even successful calls reserve space for this error in unoptimized builds.
// Smaller payloads hid an overflow when a restored import ran Array.push.
const PAYLOAD: usize = 64 - size_of::<TryReserveError>();
const DRAIN: jillclimb::ExtensionId = jillclimb::ExtensionId::new(0);
const _: () = assert!(size_of::<Diagnostic>() == 64);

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
    pump: FuelPump<RealmSlot<FuelState>>,
    pause_job: AtomicBool,
    enabled: jillclimb_host::Imports,
    fallback: jillclimb_host::Imports,
    replaced: AtomicBool,
    cancel: AtomicBool,
    strings: bool,
}

impl Services {
    fn new() -> Self {
        Self {
            checks: AtomicUsize::new(0),
            pump: FuelPump::new(),
            pause_job: AtomicBool::new(false),
            enabled: jillclimb_host::Imports::new(true),
            fallback: jillclimb_host::Imports::default(),
            replaced: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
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
        self.cancel.load(Relaxed)
    }
}

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: jillclimb::ExtensionId,
        _: jillclimb::HostCall<'_, Self>,
    ) -> Result<Option<jillclimb::HostResult>, Self::Error> {
        Ok((service == DRAIN).then_some(jillclimb::HostResult::RunPromiseJobs))
    }
}
impl jillclimb::ImportHost for Services {
    const IMPORT_TYPE: bool = true;
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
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
    shared: bool,
    other: Option<ModuleResolution>,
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
            Ok(ModuleResolution::Rejected(ErrorKind::Syntax))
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

fn drain(realm: &Realm<'_, Services>, programs: &[Program<Vec<u8>>], loader: &Loader) {
    for _ in 0..32 {
        // Separate calls keep the two pinned futures off the same native frame.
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

fn script(realm: &Realm<'_, Services>, source: &str) -> Value {
    run(pin!(realm.execute(&program(Goal::Script, source)))).unwrap()
}

/// Only the oldest job can be inspected. Guest coercions run once, and
/// dropping the caller's source and cache does not change its identity.
#[test]
fn pending_request_is_lazy_and_owned() {
    let source = r"
        let seen=0;
        Promise.resolve().then(() => seen++);
        let pending=import({ toString() { seen+=10; return '\ud800'; } },
            { get with() { seen+=100; return {}; } });
        seen;
    ";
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
        assert_eq!(
            run(pin!(realm.execute(&copy))).unwrap(),
            Value::Number(110.0)
        );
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
        assert_eq!(script(&realm, "seen"), Value::Number(111.0));
    }
}

/// Identical module images have distinct referrers. Each repeated job
/// presents the inspected identity again when asking for a fresh grant.
#[test]
fn referrer_identity() {
    let imports = "import('dep'); import('dep')";
    let registry = [
        program(Goal::Module, "export const x = 1"),
        program(Goal::Module, imports),
        program(Goal::Module, imports),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        let mut previous = None;
        for key in [ModuleKey(1), ModuleKey(2)] {
            run(pin!(realm.execute_module(key, &registry, &loader))).unwrap();
            let id = realm
                .pending_module(|request| request.referrer_id().unwrap())
                .unwrap()
                .unwrap();
            assert_ne!(Some(id), previous);
            for _ in 0..2 {
                assert!(run(pin!(realm.run_next_module_job(&registry, &loader))).unwrap());
                assert_eq!(*loader.referrer.lock().unwrap(), Some(id));
            }
            drain(&realm, &registry, &loader);
            previous = Some(id);
        }
        assert_eq!(loader.calls.load(Relaxed), 4);
    }
}

/// Restoring an import job preserves its place in the queue and demands
/// fresh authority without consuming a denied request.
#[test]
fn restore_requires_a_fresh_grant() {
    let policy = Policy::default();
    let host = Services::new();
    let realm = Realm::new(&host, &policy);
    script(&realm, "import('dep')");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let other = Services::new();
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
        program(Goal::Module, "export const x=42"),
        program(Goal::Module, "export const a=1,b=2; import('dep')"),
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
    assert_eq!(ticket.request().resource, Resource::Fuel);
    assert_eq!(loader.calls.load(Relaxed), 0);
    host.enabled.set(false);
    ticket.grant(ticket.request().maximum).unwrap();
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
    let define = r#"
        globalThis.loads = 0;
        globalThis.a = eval('()=>import("dep")');
        globalThis.b = Function('return import("dep")');
        globalThis.nested = eval("()=>(0,eval)('()=>import(\"dep\")')");
    "#;
    let invoke = r#"
        let values = [];
        let other = Reflect.apply(Function, null, ['return import("dep")']);
        a().then(v => values[0] = v);
        b().then(v => values[1] = v);
        nested()().then(v => values[2] = v);
        other().then(v => values[3] = v);
    "#;
    let definitions = [program(Goal::Module, "loads++; export const n=111;")];
    let callers = [program(Goal::Module, "loads+=10; export const n=222;")];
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
                run(pin!(realm.execute(&copy))).unwrap();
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
                                assert_eq!(request.referrer().options().goal, expected);
                                assert!(
                                    request.specifier().iter().copied().eq("dep".encode_utf16())
                                );
                            })
                            .unwrap(),
                            Some(())
                        );
                        assert!(run(pin!(r.run_next_module_job(registry, &loader))).unwrap());
                    }
                    drain(r, &[], &loader);
                    assert_eq!(loader.calls.load(Relaxed), 4);
                    assert_eq!(
                        script(
                            r,
                            "
                        loads===11 && values[0].n===111 && values[3].n===222 &&
                        values[0]===values[1] && values[0]===values[2] && values[0]!==values[3]
                    "
                        ),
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
    let source = r#"
        'use strict';
        globalThis.make = f => Reflect.apply(f, null, ['return import("dep")']);
    "#;
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&host, &policy);
        script(&realm, source);
        script(&realm, "make(Function.bind(null))()");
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
        let Value::Object(ctor) = script(&realm, "Function") else {
            panic!()
        };
        let body = script(&realm, r#""return Function('return import(\"dep\")')""#);
        let Value::Object(first) = run(pin!(realm.call(ctor, Value::Undefined, &[body]))).unwrap()
        else {
            panic!()
        };
        let Value::Object(second) = run(pin!(realm.call(first, Value::Undefined, &[]))).unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            run(pin!(realm.call(second, Value::Undefined, &[]))),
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
        "",
        r#"Promise.resolve("globalThis.read = () => import('dep')").then(eval)"#,
    );
}

/// Registering a dormant reaction does not fix its source.
#[test]
fn promise_job_source_follows_settlement() {
    check_job_source(
        "var settle; new Promise(r => settle = r).then(eval)",
        r#"settle("globalThis.read = () => import('dep')")"#,
    );
}

/// Thenable assimilation uses the same enqueue context as reaction jobs.
#[test]
fn promise_job_thenable_uses_issuing_source() {
    check_job_source(
        "",
        r#"Promise.resolve({then: eval.bind(null, "globalThis.read = () => import('dep')")})"#,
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
            script(realm, "read()");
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
    script(&realm, "eval('Promise.resolve().then(eval)')");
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
    let promise = script(
        &realm,
        r#"Promise.resolve("globalThis.read = () => import('dep')")"#,
    );
    let handler = script(&realm, "eval.bind(null)");
    let Value::Object(then) = script(&realm, "Promise.prototype.then") else {
        panic!()
    };
    run(pin!(realm.call(then, promise, &[handler]))).unwrap();
    script(&realm, "checkpoint()");
    assert!(matches!(
        run(pin!(realm.execute(&program(Goal::Script, "read()")))),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
}

/// Queue admission charges every request, even an import whose promise
/// has no handlers. Guest code cannot catch exhaustion.
#[test]
fn imports_exhaust_the_job_quota() {
    let host = Services::new();
    let code = program(
        Goal::Script,
        "try { import('a'); import('b'); } catch (e) {}",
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
            "
            import * as ns from 'self';
            import {x} from 'leaf';
            export const same=ns;
            export let count=x;
            export function advance() { return ++count; }
        ",
        ),
        program(Goal::Module, "globalThis.effects++; export const x=40"),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        script(
            &realm,
            "
            globalThis.effects=0;
            let a,b,c;
            const load = s => import(s);
            load('dep').then(m=>a=m);
            load('de'+'p').then(m=>b=m);
        ",
        );
        assert_eq!(loader.calls.load(Relaxed), 0);
        drain(&realm, &programs, &loader);
        assert_eq!(loader.calls.load(Relaxed), 2);
        assert_eq!(loader.links.load(Relaxed), 4);
        assert_eq!(
            script(
                &realm,
                "effects===1 && a===b && a.same===a && a.advance()===41 && b.count===41"
            ),
            Value::Boolean(true)
        );
        script(&realm, "load('dep').then(m=>c=m)");
        loader.deny.store(true, Relaxed);
        assert!(matches!(
            run(pin!(realm.run_next_module_job(&programs, &loader))),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        loader.deny.store(false, Relaxed);
        let changed = [program(Goal::Module, "globalThis.effects=99")];
        assert!(matches!(
            run(pin!(realm.run_next_module_job(&changed, &loader))),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        drain(&realm, &programs, &loader);
        assert_eq!(loader.calls.load(Relaxed), 5);
        assert_eq!(loader.links.load(Relaxed), 6);
        assert_eq!(
            script(
                &realm,
                "c===a && c.advance()===42 && b.count===42 && effects===1"
            ),
            Value::Boolean(true)
        );
    }
}

/// A fresh grant for identical wrapper code must not expose a dependency
/// from another graph. Rejection preserves the job for a consistent retry.
#[test]
fn cached_import_requires_the_original_dependencies() {
    for shared in [false, true] {
        let registry = [
            program(Goal::Module, "export {x} from 'leaf'"),
            program(Goal::Module, "effects++; export const x=41"),
        ];
        let changed = [
            program(Goal::Module, "export {x} from 'leaf'"),
            program(Goal::Module, "effects++; export const x=92"),
        ];
        let policy = Policy::default();
        let host = Services::new();
        let live = Realm::new(&host, &policy);
        let loader = Loader {
            shared,
            ..Loader::default()
        };
        script(
            &live,
            "let effects=0, a, b; const load=()=>import('dep'); load().then(m=>a=m)",
        );
        drain(&live, &registry, &loader);
        script(&live, "load().then(m=>b=m)");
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
                script(realm, "effects===1 && a===b && b.x===41"),
                Value::Boolean(true)
            );
        }
    }
}

/// A transitive dependency must grant the same image. A guest error
/// from its resolver rejects only the new request, not the prior namespace.
#[test]
fn cached_import_rechecks_transitive_grants() {
    let host = Services::new();
    let realm = Realm::new(&host, &Policy::default());
    let mut registry = [
        program(Goal::Module, "export {x} from 'leaf'"),
        program(Goal::Module, "export {x} from 'other'"),
        program(Goal::Module, "export const x=41"),
    ];
    let mut loader = Loader {
        other: Some(ModuleResolution::Module(ModuleKey(2))),
        ..Loader::default()
    };
    script(
        &realm,
        "let a, failed; const load=()=>import('dep'); load().then(m=>a=m)",
    );
    drain(&realm, &registry, &loader);
    script(&realm, "load().catch(e=>failed=e instanceof SyntaxError)");
    registry[2] = program(Goal::Module, "export const x=92");
    assert!(matches!(
        run_load(&realm, &registry, &loader),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    loader.other = Some(ModuleResolution::Rejected(ErrorKind::Syntax));
    drain(&realm, &registry, &loader);
    assert_eq!(script(&realm, "failed && a.x===41"), Value::Boolean(true));
}

/// A grant cannot merge distinct instances or split one instance in
/// two, even if both leaf images match. A denial cannot expose the cache.
#[test]
fn cached_grants_preserve_dependency_aliases() {
    let registry = [
        program(Goal::Module, "import 'leaf'; import 'other'"),
        program(Goal::Module, "effects++"),
        program(Goal::Module, "effects++"),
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
            "let effects=0, a, b; const load=()=>import('dep'); load().then(m=>a=m)",
        );
        drain(&realm, &registry, &select(initial));
        script(&realm, "load().then(m=>b=m)");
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
            script(&realm, "a===b && effects"),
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
        "
        trace += 'M';
        export let then = resolve => resolve(1);
        Promise.resolve().then(() => {
            trace += 'A';
            then = resolve => { trace += 'T'; resolve(2); };
        });
    ",
    )];
    let loader = Loader::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    script(
        &realm,
        r"let received, trace=''; import('\ud800').then(v => { trace+='D'; received=v; })",
    );
    assert!(run(pin!(realm.run_next_module_job(&programs, &loader))).unwrap());
    assert_eq!(script(&realm, "received"), Value::Undefined);
    let finished = "trace === 'MATD' && received === 2";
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
            while run(pin!(replay.run_next_job())).unwrap() {}
            assert_eq!(script(&replay, finished), Value::Boolean(true));
        }
        if !run(pin!(realm.run_next_job())).unwrap() {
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
            "import {missing} from 'leaf'; globalThis.effects++",
        ),
        program(Goal::Module, "export let other; globalThis.effects++"),
    ];
    script(
        &realm,
        "
        globalThis.effects=0;
        let a,b,load=s=>import(s);
        load('syntax').catch(e=>a=e);
        load('dep').catch(e=>b=e);
    ",
    );
    drain(&realm, &broken, &loader);
    assert_eq!(
        script(
            &realm,
            "effects===0 && a instanceof SyntaxError && b instanceof SyntaxError"
        ),
        Value::Boolean(true)
    );
    let throws = [program(
        Goal::Module,
        "globalThis.effects++; throw { reason:7 }",
    )];
    script(
        &realm,
        "load('dep').catch(e=>a=e);load('dep').catch(e=>b=e)",
    );
    drain(&realm, &throws, &loader);
    assert_eq!(
        script(&realm, "effects===1 && a===b && b.reason===7"),
        Value::Boolean(true)
    );
}

/// Before linking, a failed, abandoned or denied resolution leaves the
/// original request intact. A suspended operation excludes host re-entry.
#[test]
fn suspended_resolver_reentry_and_retry() {
    let programs = [program(Goal::Module, "export const n=1")];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        script(&realm, "let got; import('dep').then(m=>got=m.n)");
        let mut cx = Context::from_waker(Waker::noop());
        loader.fail.store(true, Relaxed);
        let Err(ExecutionError::Fault(Fault::Host(error))) =
            run(pin!(realm.run_next_module_job(&programs, &loader)))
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
        assert_eq!(script(&realm, "got"), Value::Number(1.0));
        script(&realm, "import('dep')");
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
    let programs = [program(Goal::Module, "globalThis.loads++")];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        let loader = Loader::default();
        script(&realm, "globalThis.loads = 0; import('dep')");
        loader.suspend.store(true, Relaxed);
        let mut job = pin!(realm.run_next_module_job(&programs, &loader));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_pending());
        host.replaced.store(true, Relaxed);
        assert!(run(job).unwrap());
        drain(&realm, &programs, &loader);
        assert_eq!(script(&realm, "loads"), Value::Number(1.0));
    }
}

/// Resolving dependencies uses the same permission across suspension.
#[test]
fn import_permission_through_linking() {
    let programs = [
        program(Goal::Module, "import 'self'; export {x} from 'leaf'"),
        program(Goal::Module, "export const x=42"),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        script(&realm, "let got; import('dep').then(m=>got=m.x)");
        loader.suspend_link.store(true, Relaxed);
        let mut job = pin!(realm.run_next_module_job(&programs, &loader));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_pending());
        host.enabled.set(false);
        assert!(run(job).unwrap());
        drain(&realm, &programs, &loader);
        assert_eq!(loader.links.load(Relaxed), 2);
        assert_eq!(script(&realm, "got"), Value::Number(42.0));
    }
}

/// Loading two reachable modules charges both before evaluating any
/// body. Reuse at the exact limit does not retain a third module.
#[test]
fn module_limit_counts_reachable_programs() {
    let records = [
        program(Goal::Module, "export {x} from 'leaf'"),
        program(Goal::Module, "export const x=42"),
    ];
    let host = Services::new();
    let loader = Loader::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for count in 0..=2 {
            policy.set(Resource::Modules, Limit::Finite(count));
            let realm = Realm::new(&host, &policy);
            script(
                &realm,
                "let got; import('dep'); import('dep').then(m=>got=m.x)",
            );
            if count < 2 {
                assert!(matches!(
                    run(pin!(realm.run_next_module_job(&records, &loader))),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
                ));
            } else {
                drain(&realm, &records, &loader);
                assert_eq!(script(&realm, "got"), Value::Number(42.0));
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
    let programs = [program(Goal::Module, "export const n = 42")];
    let measure = |scopes, deliveries| {
        let host = Services::new();
        let loader = Loader::default();
        let policy = Policy::permissive();
        let realm = Realm::new(&host, &policy);
        script(
            &realm,
            &format!(
                "let capture, next = 0;
                 for (let i = 0; i < {scopes}; i++) capture = () => i;
                 for (let i = 0; i < {deliveries}; i++) {{
                     import('dep').then(m => {{ if (i === next && m.n === 42) ++next; }});
                 }}"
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
        assert_eq!(script(&copy, "next"), Value::Number(f64::from(deliveries)));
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
        "log+='M'; export const result=await Atomics.waitAsync(view,0,0).value; log+='R';",
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Services::new();
            let live = Realm::new(&host, &policy);
            script(
                &live,
                "var view=new Int32Array(new SharedArrayBuffer(4)), log='', first, second;
                 import('dep').then(m=>{first=m; log+='A';});
                 import('dep').then(m=>{second=m; log+='B';});
                 Promise.resolve().then(()=>{log+='P';});",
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
                    script(instance, "Atomics.notify(new Int32Array(view.buffer),0)"),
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
                        "log==='MPRAB' && first===second && first.result==='ok'"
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
        "globalThis.calls++; export const n=await new Promise(r=>{globalThis.wake=r;});",
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &policy);
        let Value::Object(p) = script(
            &realm,
            "globalThis.calls=0; const get=()=>import('dep');
             const p=get(),q=get(); let seen; p.then(m=>{seen=m.n;}); p",
        ) else {
            panic!("missing import promise")
        };
        let Value::Object(q) = script(&realm, "q") else {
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
        script(&realm, "Promise.prototype.then=()=>{ throw 17; }");
        assert!(run_load(&realm, &programs, &loader).unwrap());
        assert!(!run_job(&realm).unwrap());
        script(&realm, "wake(42)");
        // Resume the body, then settle its top-level evaluation promise.
        for _ in 0..2 {
            assert!(run_job(&realm).unwrap());
            assert_eq!(realm.promise_result(p).unwrap(), None);
        }
        assert!(run_job(&realm).unwrap());
        let namespace = realm.promise_result(p).unwrap().unwrap();
        assert!(matches!(namespace, Value::Object(_)));
        assert_eq!(realm.promise_result(q).unwrap(), None);
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(q).unwrap(), Some(namespace));
        assert_eq!(script(&realm, "seen"), Value::Undefined);
        assert!(run_job(&realm).unwrap());
        assert_eq!(script(&realm, "seen"), Value::Number(42.0));
        let Value::Object(third) = script(&realm, "get()") else {
            panic!("missing third promise")
        };
        assert!(run_load(&realm, &programs, &loader).unwrap());
        assert_eq!(realm.promise_result(third).unwrap(), None);
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(third).unwrap(), Some(namespace));
        assert_eq!(loader.calls.load(Relaxed), 4);
        assert_eq!(script(&realm, "calls"), Value::Number(1.0));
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
        "export let then=r=>r(11); await 0;
         Promise.resolve().then(()=>{then=r=>r(22);});
         globalThis.change=()=>{then=r=>r(33);};",
    )];
    let Value::Object(p) = script(&realm, "import('dep')") else {
        panic!("missing promise")
    };
    assert!(run_load(&realm, &programs, &loader).unwrap());
    // Body, export update, top-level completion and namespace resolution.
    for _ in 0..4 {
        assert!(run_job(&realm).unwrap());
        assert_eq!(realm.promise_result(p).unwrap(), None);
    }
    script(&realm, "change()");
    assert!(run_job(&realm).unwrap());
    assert_eq!(realm.promise_result(p).unwrap(), Some(Value::Number(22.0)));
    assert!(!run_job(&realm).unwrap());
}

/// An unreachable await still marks a module asynchronous. Immediate and
/// delayed throws preserve object identity on every authorized request.
#[test]
fn asynchronous_import_rejections() {
    for body in [
        "if(false) await 0; throw marker;",
        "await Promise.reject(marker);",
    ] {
        let programs = [program(
            Goal::Module,
            &format!("globalThis.calls++; {body}"),
        )];
        let host = Services::new();
        let loader = Loader::default();
        let realm = Realm::new(&host, &Policy::default());
        let reason = script(
            &realm,
            "globalThis.calls=0; const get=()=>import('dep'); globalThis.marker={}",
        );
        for _ in 0..2 {
            let Value::Object(p) = script(&realm, "get()") else {
                panic!("missing promise")
            };
            assert!(run_load(&realm, &programs, &loader).unwrap());
            assert_eq!(realm.promise_result(p).unwrap(), None);
            drain(&realm, &programs, &loader);
            assert!(
                matches!(realm.promise_result(p), Err(ExecutionError::Exception(v)) if v == reason)
            );
        }
        assert_eq!(script(&realm, "calls"), Value::Number(1.0));
    }
}

/// Both dormant imports become ready together. Original and tightened
/// restore quotas bypass guest catch handlers and prevent partial delivery.
#[test]
fn asynchronous_import_quota() {
    let programs = [program(
        Goal::Module,
        "try {await new Promise(r=>{globalThis.wake=r;});} catch(e){}",
    )];
    let host = Services::new();
    let loader = Loader::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for count in [1, 2] {
            policy.set(Resource::Jobs, Limit::Finite(count));
            let realm = Realm::new(&host, &policy);
            script(&realm, "const get=()=>import('dep')");
            for _ in 0..2 {
                script(&realm, "get()");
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
                    script(&copy, "wake()");
                    assert!(run_job(&copy).unwrap());
                    assert!(matches!(
                        run_job(&copy),
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                    ));
                }
            }
            script(&realm, "wake()");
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
    for tail in ["export const n=42;", "throw reason;"] {
        let programs = [program(
            Goal::Module,
            &format!("globalThis.calls++; await new Promise(r=>{{globalThis.wake=r;}}); {tail}"),
        )];
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let realm = Realm::new(&host, &policy);
                script(
                    &realm,
                    "globalThis.calls=0; globalThis.reason={};
                     const get=()=>import('dep'); let a,b;
                     const got=x=>{a=x;}; get().then(got,got);",
                );
                assert!(run_load(&realm, &programs, &loader).unwrap());
                script(&realm, "const next=x=>{b=x;}; get().then(next,next);");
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
                            script(instance, "wake()");
                        } else {
                            assert!(run_job(instance).unwrap());
                        }
                    }
                    compare(&realm, &copy, encoding);
                }
                assert!(!run_job(&realm).unwrap());
                let condition = if tail.starts_with("throw") {
                    "a===reason"
                } else {
                    "a.n===42"
                };
                assert_eq!(
                    script(&realm, &format!("calls===1 && a===b && {condition}")),
                    Value::Boolean(true)
                );
            }
        }
    }
}

fn pending_cycle(realm: &Realm<'_, Services>, n: u32) -> [Program<Vec<u8>>; 2] {
    let programs = [
        program(
            Goal::Module,
            "import * as leaf from 'leaf'; export {leaf};
             export let count = start; export function bump() { return ++count; }
             globalThis.link = leaf; effects += 'M';
             await new Promise(r => { globalThis.wake = r; });
             leaf.root.bump(); effects += 'R';",
        ),
        program(
            Goal::Module,
            "export * as root from 'self'; export {count as alias} from 'self';",
        ),
    ];
    script(
        realm,
        &format!(
            "var start = {n}, effects = '', first, second;
             const load = () => import('dep');
             load().then(m => {{ first = m; effects += 'A'; }});
             load().then(m => {{ second = m; effects += 'B'; }});"
        ),
    );
    let loader = Loader::default();
    assert!(run_load(realm, &programs, &loader).unwrap());
    assert_eq!(loader.calls.load(Relaxed), 1);
    assert_eq!(
        script(
            realm,
            "effects === 'M' && link.root.leaf === link && link.alias === start"
        ),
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
                let changed = [program(Goal::Module, "effects += 'X'")];
                assert!(matches!(
                    run_load(instance, &changed, &loader),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                assert!(run_load(instance, &programs, &loader).unwrap());
                assert_eq!(loader.calls.load(Relaxed), 2);
                assert_eq!(loader.links.load(Relaxed), 2);

                assert!(!run_job(instance).unwrap());
                assert_eq!(
                    script(
                        instance,
                        "wake(); effects === 'M' && link.root.bump() === 41 &&
                         link.alias === 41 && !Reflect.set(link, 'alias', 17)"
                    ),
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
                    script(
                        instance,
                        "effects === 'MRAB' && first === second && link.root === first &&
                         first.leaf === link && first.count === 42 && link.alias === 42 &&
                         link.root.bump() === 43 && second.leaf.alias === 43"
                    ),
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
                assert_eq!(script(&restored, "link.alias"), Value::Number(value));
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
        let Value::Object(a) = script(&realm, "import('dep')") else {
            panic!("missing import")
        };
        let Value::Object(b) = script(&realm, r"import('\ud800')") else {
            panic!("missing import")
        };
        for source in ["export const a=await 0;", "export const b=await 1;"] {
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
                let p = owner(a.index());
                let q = owner(b.index());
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
                let first = restored.promise_result(a).unwrap().unwrap();
                let second = restored.promise_result(b).unwrap().unwrap();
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
        "try { import('dep'); true } catch(e) { false }",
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
    let setup = r"
        globalThis.effects = 0;
        let status = '', results = [];
        const load = () => import('dep').then(
            value => { status += '+'; results.push(value); },
            reason => { status += '-'; results.push(reason); });
        load();
    ";
    for (body, status, check) in [
        (
            "export let n=42; export function inc(){n++}",
            "++",
            "first.inc(); second.n===43",
        ),
        ("throw -0", "--", "Object.is(first,-0)"),
        ("throw NaN", "--", "Number.isNaN(first)"),
        ("throw 1099511627776n", "--", "first===1099511627776n"),
        ("throw { n:42 }", "--", "first.n===42"),
        ("throw Symbol('reason')", "--", "typeof first==='symbol'"),
    ] {
        let registry = [program(Goal::Module, &format!("effects++; {body}"))];
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Services::new();
            let initial = Realm::new(&host, &policy);
            script(&initial, setup);
            let loader = Loader::default();
            assert!(run(pin!(initial.run_next_module_job(&registry, &loader))).unwrap());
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
                    script(&restored, "load()");
                    fresh.deny.store(true, Relaxed);
                    assert!(matches!(
                        run(pin!(restored.run_next_module_job(&registry, &fresh))),
                        Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::ModuleLoader
                        )))
                    ));
                    assert_eq!(fresh.calls.load(Relaxed), 1);
                    fresh.deny.store(false, Relaxed);
                    drain(&restored, &registry, &fresh);
                    assert_eq!(fresh.calls.load(Relaxed), 2);
                    let expect = format!(
                        "let first = results[0], second = results[1];
                         effects === 1 && status === '{status}' && Object.is(first,second)"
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
        ("if(false) await 0; export let n=1;", true, false),
        ("await 0; throw 13;", true, false),
        ("export async function nested(){await 0;}", false, false),
        ("import 'leaf'; await 0;", false, true),
    ] {
        let registry = [
            program(Goal::Module, source),
            program(Goal::Module, "throw 23;"),
        ];
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&host, &policy);
            let Value::Object(other) =
                script(&realm, "var ticket=import('dep'); Promise.resolve()")
            else {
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
    let registry = [program(Goal::Module, "export default {}")];
    let wrong_goal = [program(Goal::Script, "throw 42")];
    let body = r"
        let result;
        Promise.all([
            import('dep', {with:{type:'\uD800'}}),
            import('dep'),
            import('dep', {with:{type:'\uD800'}})
        ]).then(([a,b,c]) => {result = a !== b && a === c;});
    ";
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
        assert_eq!(script(&realm, "result"), Value::Boolean(true));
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
            "globalThis.loads++; export let x=1; export function inc(){x++}",
        ),
        program(
            Goal::Module,
            "import * as ns from 'self'; globalThis.ns=ns;",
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
        script(&realm, "globalThis.loads=0");
        run(pin!(realm.execute_module(ModuleKey(1), &registry, &loader))).unwrap();
        script(
            &realm,
            "import('dep').then(m => {m.inc(); globalThis.same=m===ns})",
        );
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
            let wrong = [program(Goal::Module, "globalThis.loads++")];
            assert!(matches!(
                run_load(r, &wrong, &loader),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
            drain(r, &registry, &loader);
            assert_eq!(
                script(r, "same && loads===1 && ns.x===2"),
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
        program(Goal::Module, "globalThis.loads++; export let count=1;"),
        program(Goal::Module, "export const other=2;"),
        program(
            Goal::Module,
            r"
            import 'leaf';
            import 'dep' with { type:'text', mode:'one' };
            import 'dep' with { mode:'text' };
            import 'dep' with { type:'json' };
            import * as original from 'dep';
            import 'd\u0065p' with { type:'text' };
            Promise.all([import('dep', {with: {type:'text'}}), import('dep')])
                .then(([a,b]) => globalThis.same = a===original && b===original);",
        ),
    ];
    let realm = Realm::new(&host, &policy);
    script(&realm, "globalThis.loads=0");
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
        assert_eq!(script(r, "same && loads===1"), Value::Boolean(true));
    }
    assert_eq!(loader.calls.load(Relaxed), 4);
}

/// A shared synchronous failure survives a checkpoint. A new importer
/// gets the original thrown object and cannot restart the failed body.
#[test]
fn failed_shared_modules_keep_the_reason() {
    let registry = [
        program(Goal::Module, "effects++; throw token;"),
        program(Goal::Module, "import 'self'; effects+=10;"),
    ];
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let token = script(&realm, "globalThis.effects=0; globalThis.token={}");
    assert!(
        matches!(run(pin!(realm.execute_module(ModuleKey(1), &registry, &loader))),
        Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == token)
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
    for r in [&realm, &copy] {
        script(
            r,
            "import('dep').catch(error => { globalThis.caught=error; })",
        );
        drain(r, &registry, &loader);
        assert!(
            matches!(run(pin!(r.execute_module(ModuleKey(1), &registry, &loader))),
            Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == token)
        );
        assert_eq!(
            script(r, "caught===token && effects===1"),
            Value::Boolean(true)
        );
    }
}

/// A dependency that already rejected stops the next import immediately.
/// Its unvisited sibling can still run once on a separate request.
#[test]
fn rejected_async_dependency_precedes_later_siblings() {
    let registry = [
        program(Goal::Module, "await 0; effects++; throw token;"),
        program(Goal::Module, "effects+=10;"),
        program(Goal::Module, "import 'dep'; import 'leaf'; effects+=100;"),
    ];
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let host = Services::new();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let token = script(&realm, "globalThis.effects=0; globalThis.token={}");
    script(&realm, "import('dep').catch(e => { globalThis.caught=e; })");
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
    for r in [&realm, &copy] {
        assert!(matches!(
            run(pin!(r.execute_module(ModuleKey(2), &registry, &loader))),
            Err(jillclimb::ModuleError::Execution(ExecutionError::Exception(v))) if v == token
        ));
        assert_eq!(
            script(r, "caught===token && effects===1"),
            Value::Boolean(true)
        );
        for _ in 0..2 {
            run(pin!(r.execute_module(ModuleKey(1), &registry, &loader))).unwrap();
        }
        assert_eq!(script(r, "effects"), Value::Number(11.0));
    }
}

/// Scanning a referrer's exports is interruptible even when the dynamic
/// request has no static match and the host ultimately denies it.
#[test]
fn funded_referrer_search() {
    let mut source = String::from("const x = 1; import('dep');");
    for i in 0..256 {
        source.push_str(&format!("export {{x as name{i}}};"));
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
        assert_eq!(ticket.request().resource, Resource::Fuel);
        ticket.grant(ticket.request().minimum).unwrap();
    }
    assert_eq!(loader.calls.load(Relaxed), 1);
    assert!(peak < 128, "peak: {peak}");
}

/// Every instance creates a distinct `import.meta` even for identical source.
#[test]
fn metadata_restore_work() {
    module_growth(Goal::Module, "import.meta; effects++");
}

/// Loading the same specifier from different scripts records separate outcomes.
#[test]
fn history_restore_work() {
    module_growth(Goal::Script, "import('dep')");
}

fn module_growth(goal: Goal, source: &str) {
    let entry = program(goal, source);
    let registry = [program(Goal::Module, "effects++")];
    let loader = Loader::default();
    let policy = Policy::permissive();
    let [base, small, large] = [0, 512, 1024].map(|n| {
        let host = Services::new();
        let realm = Realm::new(&host, &policy);
        script(&realm, "let effects=0");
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
        assert_eq!(script(&restored, "effects"), Value::Number(f64::from(n)));
        checks
    });
    // Exclude the cost of the intrinsics. Doubling the number of records
    // allows for index growth, but not a scan of each preceding program.
    assert!(
        2 * (large - base) <= 5 * (small - base),
        "base: {base}, small: {small}, large: {large}"
    );
}
