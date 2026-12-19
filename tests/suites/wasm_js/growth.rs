//! Wasm bridge recovery after catchable JavaScript call and buffer limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use jillclimb::{CompileOptions, ExtensionHost, Host, HostDispatch, HostResult, Value};
use jillclimb_extension_wasm::{Bridge, RestoreCatalog, RestoreModules};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_wasm_host::{Reader, Stream, wat};
use jillclimb_wasm_js_host::{SERVICE, Wasm};
use willclimb::Limits;

const PROTOTYPE: u32 = 7;
const CONSTRUCT_MODULE: u32 = 16;
const VALIDATE: u32 = 17;
const MODULE_EXPORTS: u32 = 19;
const OPTIONS: u32 = 32;
const OPTION_KEY: u32 = 33;
const BUILTINS_REPLY: u32 = 1;
const COMPILE: u32 = 49;
const INSTANCE: u32 = 64;
const FUNCTION: u32 = 65;
const CALLBACK: u32 = 5;
const CALLBACK_ITEMS: u32 = 6;
const NOTIFY_VIEW: u32 = 9;
const GLOBAL: u32 = 96;
const TYPE_NAME_REPLY: u32 = 3;
const GLOBAL_VALUE: u32 = 97;
const GLOBAL_SET: u32 = 98;
const TABLE_LENGTH: u32 = 100;
const TABLE_GET: u32 = 102;
const EXCEPTION: u32 = 108;
const EXCEPTION_GET: u32 = 111;
const ITEMS: u32 = 170;
const FROM_ARRAY: u32 = 190;

#[derive(Clone, Copy)]
enum Refusal {
    Stop(u32),
    FunctionReply(u32),
    GlobalStep,
    Compile(CompileFault),
    KeyStep,
    IntrinsicPromise,
    CallbackHeader(Value),
    NonString,
    InvalidFlag(Flag),
}

#[derive(Clone, Copy)]
enum CompileFault {
    InstanceStep,
    ExtraState,
    Primitive,
}

#[derive(Clone, Copy)]
enum Flag {
    Strings,
    Duplicate,
}

#[derive(Clone, Copy)]
enum Registry {
    ExternIndex,
    Externs,
    Callbacks,
}

struct Limited<'a> {
    bridge: Mutex<Option<Bridge<'a, Wasm>>>,
    wasm: &'a Wasm,
    stop: Arc<AtomicBool>,
    access: Mutex<Option<(u32, usize)>>,
    watch: Option<u32>,
    first_only: bool,
    pending_reply: bool,
    compile_fault: Option<CompileFault>,
    reply_step: Option<u32>,
    replace_key: Option<AtomicBool>,
    header: Option<(Registry, Value, AtomicUsize)>,
    invalid_flag: Option<Flag>,
    observing: AtomicBool,
    polls: AtomicUsize,
    last: usize,
}

impl<'a> Limited<'a> {
    fn new(wasm: &'a Wasm) -> Self {
        Self {
            bridge: Mutex::new(Some(Bridge::new(
                wasm,
                conformance_policy(),
                Limits::default(),
            ))),
            wasm,
            stop: Arc::default(),
            access: Mutex::new(None),
            watch: None,
            first_only: false,
            pending_reply: false,
            compile_fault: None,
            reply_step: None,
            replace_key: None,
            header: None,
            invalid_flag: None,
            observing: AtomicBool::new(false),
            polls: AtomicUsize::new(0),
            last: usize::MAX,
        }
    }

    fn execute(&self, source: &str) -> Value {
        let policy = conformance_policy();
        let realm = run(jillclimb_extension_wasm::realm(self, &policy, SERVICE)).unwrap();
        let code = run(jillclimb::compile(
            &Local,
            source,
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        run(realm.execute(&code)).unwrap()
    }
}

impl Host for Limited<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        if self.observing.load(SeqCst) && self.polls.fetch_add(1, SeqCst) == self.last {
            self.stop.store(true, SeqCst);
        }
        if self.stop.swap(false, SeqCst) {
            self.wasm.local.cancelled.store(true, SeqCst);
        }
        false
    }
}

impl<C: Copy + Send> jillclimb::StackHost<C> for Limited<'_> {
    type Callers = Self;

    fn frame_provider(&self) -> &Self {
        self
    }

    fn call_limit(&self) -> Option<usize> {
        Some(32)
    }
}

jillclimb_host::implement_storage!(Limited<'_> => jillclimb_host::implement_storage, 65536; callers);

impl ExtensionHost for Limited<'_> {
    const OWNERS: Option<&'static jillclimb::ExtensionOwners> = {
        static OWNERS: jillclimb::ExtensionOwners = jillclimb::ExtensionOwners::new();
        Some(&OWNERS)
    };

    fn native_service(&self, service: jillclimb::ExtensionId) -> bool {
        service == SERVICE
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        assert_eq!(service, SERVICE);
        let key = call.method_id() == Some(OPTION_KEY);
        if key && host.pending_reply && call.resumed().is_some() {
            // An ordinary promise cannot consume this native continuation.
            // Refuse it before either persistent function can escape.
            assert!(std::pin::pin!(call.pending_promise()).await.is_err());
            return Ok(Some(HostResult::Throw(jillclimb::Immediate::Null)));
        }
        let compile = call.method_id() == Some(COMPILE);
        if let Some(fault) = host.compile_fault
            && compile
            && call.resumed().is_none()
        {
            let mut call = call.native().unwrap();
            let context = call.context().unwrap();
            let (method, step, state) = match fault {
                CompileFault::InstanceStep => ("Module", 3, Value::Undefined),
                CompileFault::ExtraState => ("Module", 2, Value::Null),
                CompileFault::Primitive => ("toWellFormed", 2, Value::Undefined),
            };
            let Value::Object(callee) = call.own_data(context, method).await.unwrap() else {
                panic!("missing callback")
            };
            let input = call.arguments()[0];
            return Ok(Some(call.finish(jillclimb::NativeResult::Call {
                callee,
                receiver: Value::Number(7.0),
                new_target: (!matches!(fault, CompileFault::Primitive)).then_some(callee),
                args: jillclimb::HostArguments::One(input),
                resume: jillclimb::HostResume { step, state },
            })));
        }
        let global = call.method_id() == Some(GLOBAL) && host.watch == Some(GLOBAL);
        if ((key && host.watch == Some(OPTION_KEY)) || global)
            && host.polls.fetch_add(1, SeqCst) == 0
        {
            let mut call = call.native().unwrap();
            let context = call.context().unwrap();
            let Value::Object(callee) = call.own_data(context, "toWellFormed").await.unwrap()
            else {
                panic!("missing string intrinsic")
            };
            let input = call.arguments()[0];
            let (receiver, step, state) = if global {
                // Pretend to have read mutability before the type name.
                let Value::Object(object) = input else {
                    panic!("missing descriptor")
                };
                let name = call.own_data(object, "value").await.unwrap();
                let state = call.state(&[]).await.unwrap();
                (name, TYPE_NAME_REPLY, Value::Object(state))
            } else {
                // Mislabel the key coercion as an options dictionary lookup.
                (input, BUILTINS_REPLY, Value::Undefined)
            };
            return Ok(Some(call.finish(jillclimb::NativeResult::Call {
                callee,
                receiver,
                new_target: None,
                args: jillclimb::HostArguments::None,
                resume: jillclimb::HostResume { step, state },
            })));
        }
        let method = call.method_id();
        if method == Some(OPTIONS)
            && let Some(flag) = host.invalid_flag
        {
            let mut call = call.native().unwrap();
            let (strings, duplicate) = match flag {
                Flag::Strings => (Value::Null, Value::Boolean(false)),
                Flag::Duplicate => (Value::Boolean(true), Value::Null),
            };
            let record = call
                .record(&[
                    ("strings", strings),
                    ("duplicate", duplicate),
                    ("namespace", Value::Null),
                ])
                .await
                .unwrap();
            return Ok(Some(
                call.finish(jillclimb::NativeResult::Return(Value::Object(record))),
            ));
        }
        if key
            && host
                .replace_key
                .as_ref()
                .is_some_and(|key| key.swap(false, SeqCst))
        {
            return Ok(Some(
                call.native()
                    .unwrap()
                    .finish(jillclimb::NativeResult::Return(Value::Number(0.0))),
            ));
        }
        if method == Some(GLOBAL_VALUE)
            && let Some((registry, replacement, reads)) = &host.header
            && let step @ (0 | 2) = reads.fetch_add(1, SeqCst)
        {
            let mut native = call.native().unwrap();
            let ctx = native.context().unwrap();
            let (name, original) = match registry {
                Registry::Externs => ("externs", 1.0),
                Registry::ExternIndex => ("externs", 0.0),
                Registry::Callbacks => ("callbacks", 2.0),
            };
            let Value::Object(table) = native.own_data(ctx, name).await.unwrap() else {
                unreachable!()
            };
            let replacement = if step == 0 {
                *replacement
            } else {
                Value::Number(original)
            };
            if matches!(registry, Registry::ExternIndex) {
                let Value::Object(ids) = native.own_data(table, "ids").await.unwrap() else {
                    unreachable!()
                };
                let key = native.own_data(table, 0u32).await.unwrap();
                native.map_set(ids, key, replacement).await.unwrap();
            } else {
                native.put(table, "length", replacement).await.unwrap();
            }
            return Ok(Some(
                native.finish(jillclimb::NativeResult::Return(replacement)),
            ));
        }
        let mut bridge = host.bridge.lock().unwrap().take().unwrap();
        if let Some(id) = call.method_id()
            && let Some((_, len)) = host.access.lock().unwrap().take_if(|(op, _)| *op == id)
        {
            if id == EXCEPTION_GET {
                // Exception indices undergo guest coercion before the first
                // Wasm read. Stop at the first JS poll of this request.
                host.stop.store(true, SeqCst);
            } else {
                host.wasm.local.faults().cancel_read = Some((len, 0, Arc::clone(&host.stop)));
            }
        }
        let watch =
            call.method_id() == host.watch && (!host.first_only || host.polls.load(SeqCst) == 0);
        let phase = host
            .reply_step
            .is_none_or(|step| call.resumed().is_some_and(|(r, _)| r.step == step));
        host.observing.store(watch && phase, SeqCst);
        let result = bridge.dispatch(call).await;
        host.observing.store(false, SeqCst);
        let result = if host.wasm.local.cancelled.swap(false, SeqCst) {
            assert!(matches!(result, Err(willclimb::Error::Cancelled)));
            HostResult::Throw(jillclimb::Immediate::Null)
        } else if (global
            || (compile && host.compile_fault.is_some())
            || key
            || matches!(
                (&host.header, method),
                (
                    Some((Registry::Externs | Registry::ExternIndex, ..)),
                    Some(GLOBAL_SET | GLOBAL_VALUE)
                ) | (Some((Registry::Callbacks, ..)), Some(INSTANCE))
            )
            || (host.replace_key.is_some() && method == Some(OPTIONS))
            || (host.invalid_flag.is_some() && method == Some(VALIDATE)))
            && matches!(result, Err(willclimb::Error::InvalidState))
        {
            HostResult::Throw(jillclimb::Immediate::Null)
        } else {
            result.unwrap()
        };
        *host.bridge.lock().unwrap() = Some(bridge);
        Ok(Some(result))
    }
}

fn check(module: &str, script: &str) {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(module);
    let source = format!(
        include_str!("growth_cases/check.js.in"),
        bytes = bytes,
        script = script
    );
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

/// A zero-page grow must detach the previous buffer before control returns
/// to JS. Reaching the call limit must fail before growth commits, and
/// a later no-op call must never finish an interrupted detachment.
#[test]
fn call_limit() {
    check(
        include_str!("growth_cases/call_limit.wat"),
        include_str!("growth_cases/call_limit.js"),
    );
}

/// Wasm storage can grow beyond the largest JS buffer. Neither failed
/// materialization nor a second growth may leave any old buffer attached.
#[test]
fn buffer_limit() {
    check(
        include_str!("growth_cases/buffer_limit.wat"),
        include_str!("growth_cases/buffer_limit.js"),
    );
}

/// A direct grow cannot keep the old view live if its replacement is too large.
#[test]
fn direct_buffer_limit() {
    check(
        include_str!("growth_cases/direct_buffer_limit.wat"),
        include_str!("growth_cases/direct_buffer_limit.js"),
    );
}

/// An oversized shared growth must not block detachment of another memory.
/// The existing shared prefix stays live in both directions.
#[test]
fn shared_buffer_limit() {
    check(
        include_str!("growth_cases/shared_buffer_limit.wat"),
        include_str!("growth_cases/shared_buffer_limit.js"),
    );
}

/// If the language call limit interrupts creation, the next read must not
/// reuse a wrapper without the native identity needed for the reverse trip.
#[test]
fn interrupted_wrapper() {
    check(
        include_str!("growth_cases/interrupted_wrapper.wat"),
        include_str!("growth_cases/interrupted_wrapper.js"),
    );
}

/// A callback interrupted between native suspension and dispatch must
/// never receive a reply intended for an earlier invocation.
#[test]
fn interrupted_callback() {
    interrupted_entry(
        include_str!("growth_cases/call_nested.raw.wat"),
        include_str!("growth_cases/return_reply.js"),
    );
}

/// A thrown reply must unwind the caller's handlers, not those of the
/// deepest interrupted callback.
#[test]
fn interrupted_throw() {
    interrupted_entry(
        include_str!("growth_cases/call_nested.raw.wat"),
        include_str!("growth_cases/throw_reply.js"),
    );
}

/// A shared notification also suspends the current native invocation.
#[test]
fn interrupted_notification() {
    interrupted_entry(
        include_str!("growth_cases/notify.raw.wat"),
        include_str!("growth_cases/return_reply.js"),
    );
}

/// An empty window consumes no packed units and cannot poll the Wasm payer.
#[test]
fn stop_empty() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(include_str!("cases/characters.wat"));
    *host.access.lock().unwrap() = Some((FROM_ARRAY, 4));
    let source = format!(include_str!("growth_cases/read_empty.js.in"), bytes = bytes);
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

fn interrupted_entry(step: &str, reply: &str) {
    let bytes = wat(&format!(
        include_str!("growth_cases/interrupted_entry.wat.in"),
        step = step
    ));
    // Probe both sides of the catchable call limit without assuming how
    // many frames the bridge or an exposed memory refresh will consume.
    let source = format!(
        include_str!("growth_cases/interrupted_entry.js.in"),
        bytes = bytes,
        reply = reply
    );
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    assert_eq!(host.execute(&source), Value::Number(42.0));
    host.bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut Stream::default())
        .unwrap();
}

/// Allocating an empty reflection result can stop its Wasm payer. Retry the same module.
#[test]
fn stop_reflect() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    *host.access.lock().unwrap() = Some((MODULE_EXPORTS, bytes.len()));
    let source = format!(include_str!("growth_cases/reflect.js.in"), bytes = bytes);
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

/// Converting an i64 global to `BigInt` can stop the payer after its final store read.
#[test]
fn stop_global() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    *host.access.lock().unwrap() = Some((GLOBAL_VALUE, 1));
    let source = include_str!("growth_cases/global.js");
    assert_eq!(host.execute(source), Value::Boolean(true));
}

/// A missing or stale live header must never let a setter reuse an issued key.
#[test]
fn invalid_extern_header() {
    for replacement in [
        Value::Undefined,
        Value::Number(0.0),
        Value::Number(2.0),
        Value::Number(4_294_967_296.0),
    ] {
        let wasm = Wasm::default();
        let mut host = Limited::new(&wasm);
        host.header = Some((Registry::Externs, replacement, AtomicUsize::new(0)));
        let source = include_str!("growth_cases/extern_header.js");
        assert_eq!(
            host.execute(source),
            Value::Boolean(true),
            "{replacement:?}"
        );
    }
}

/// A stale live header cannot redirect an existing instance to a new callback.
#[test]
fn invalid_callback_header() {
    let bytes = wat(include_str!("cases/callback_result_validation.wat"));
    let source = format!(
        include_str!("growth_cases/callback_header.js.in"),
        bytes = bytes
    );
    for replacement in [
        Value::Number(1.0),
        Value::Number(0.0),
        Value::Number(3.0),
        Value::Number(4_294_967_296.0),
        Value::Undefined,
    ] {
        restore_reply(
            Refusal::CallbackHeader(replacement),
            &source,
            include_str!("growth_cases/callback_registry.js"),
        );
    }
}

/// A stopped global setter cannot run guest coercion or change the old value.
#[test]
fn stop_global_set() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    *host.access.lock().unwrap() = Some((GLOBAL_SET, 1));
    let source = include_str!("growth_cases/global_set.js");
    assert_eq!(host.execute(source), Value::Boolean(true));
}

/// Cancellation while preparing a numeric argument must precede guest coercion.
#[test]
fn stop_parameter() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(include_str!("growth_cases/parameter.wat"));
    *host.access.lock().unwrap() = Some((FUNCTION, 1));
    let source = format!(
        include_str!("growth_cases/check.js.in"),
        bytes = bytes,
        script = include_str!("growth_cases/parameter.js")
    );
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

/// A stop before payload iteration must defer both iteration and coercion until retry.
#[test]
fn stop_payload() {
    let wasm = Wasm::default();
    let mut host = Limited::new(&wasm);
    host.watch = Some(EXCEPTION);
    host.last = 0;
    assert_eq!(
        host.execute(include_str!("growth_cases/payload.js")),
        Value::Boolean(true)
    );
}

/// A stopped exception read cannot coerce the index or lose the external reference.
#[test]
fn stop_exception() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    *host.access.lock().unwrap() = Some((EXCEPTION_GET, 1));
    assert_eq!(
        host.execute(include_str!("growth_cases/exception.js")),
        Value::Boolean(true)
    );
}

/// A stopped table read cannot coerce the index or lose the external reference.
#[test]
fn stop_table_get() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    *host.access.lock().unwrap() = Some((TABLE_GET, 1));
    assert_eq!(
        host.execute(include_str!("growth_cases/table_read.js")),
        Value::Boolean(true)
    );
}
/// Allocating the hidden slots of a module can stop its Wasm payer.
#[test]
fn stop_publish() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    *host.access.lock().unwrap() = Some((CONSTRUCT_MODULE, bytes.len()));
    let source = format!(include_str!("growth_cases/publish.js.in"), bytes = bytes);
    assert_eq!(host.execute(&source), Value::Boolean(true));

    // Arena admission is permanent. The refused wrapper must leave a
    // charged, restorable catalog with the same count as its host arena.
    let mut stream = Stream::default();
    let saved = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut stream)
        .unwrap();
    let mut fresh = Wasm::default();
    assert_eq!(saved.modules, wasm.retained_modules());
    fresh.max_modules = Some(saved.modules);
    let mut catalog = RestoreCatalog::new(&fresh);
    run(Bridge::restore(
        &mut catalog,
        conformance_policy(),
        Limits::default(),
        &saved,
        &mut jillclimb_wasm_host::Reader(&stream.0),
    ))
    .unwrap();
    // Restored images consume the same quota without occupying permanent slots.
    assert_eq!(fresh.retained_modules(), 0);
    assert!(matches!(
        fresh.reserve_modules(1),
        Err(willclimb::Error::Limit(willclimb::Resource::Modules))
    ));
    drop(catalog);
    fresh.reserve_modules(saved.modules).unwrap();
}

/// Stop Wasm at the last JS poll when acquiring the permanent service root.
#[test]
fn stop_install() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    drop(run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap());
    let last = host.polls.load(SeqCst).checked_sub(1).unwrap();

    let mut host = Limited::new(&wasm);
    host.last = last;
    assert!(run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).is_err());
    assert!(
        host.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .is_none()
    );
    // Failed setup requires a fresh realm. The host can accept another request.
    host.last = usize::MAX;
    drop(run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap());
}

/// A stop during JS regrant leaves the one-time saved claim available.
#[test]
fn stop_regrant() {
    let [wasm, fresh] = [Wasm::default(), Wasm::default()];
    let policy = conformance_policy();
    let host = Limited::new(&wasm);
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let mut stream = Stream::default();
    let mut data = Output::new(Encoding::Varint);
    let (js, saved) = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot_pair(&realm, &mut data, &mut stream)
        .unwrap()
        .into_parts();
    let target = Limited::new(&fresh);
    let copy = run(jillclimb::Realm::restore(
        &target,
        &policy,
        &js,
        &mut data.input(),
    ))
    .unwrap();
    let mut catalogs = [
        RestoreCatalog::new(&fresh),
        RestoreCatalog::new(&fresh),
        RestoreCatalog::new(&fresh),
    ];
    let mut attempts = catalogs.iter_mut();
    let mut restore = || {
        run(Bridge::restore(
            attempts.next().unwrap(),
            policy.clone(),
            Limits::default(),
            &saved,
            &mut Reader(&stream.0),
        ))
        .unwrap()
    };
    let stopped = restore();
    target.stop.store(true, SeqCst);
    let refused = stopped.trusted_rebind(&copy, SERVICE);
    assert!(fresh.local.cancelled.swap(false, SeqCst));
    assert!(matches!(
        refused,
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::Cancelled
        ))
    ));
    let live = restore().trusted_rebind(&copy, SERVICE).unwrap();
    assert!(live.bound().is_some());
    assert!(restore().trusted_rebind(&copy, SERVICE).is_err());
}

/// Returning a wide table length allocates a `BigInt` after the last store read.
#[test]
fn stop_wide_length() {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    *host.access.lock().unwrap() = Some((TABLE_LENGTH, 1));
    assert_eq!(
        host.execute(include_str!("growth_cases/wide_length.js")),
        Value::Boolean(true)
    );
}

/// A stopped `BigInt` reply cannot erase the completed effect or repeat it on recovery.
#[test]
fn stop_result() {
    let bytes = wat(include_str!("growth_cases/result.wat"));
    let source = format!(
        include_str!("growth_cases/check.js.in"),
        bytes = bytes,
        script = include_str!("growth_cases/result.js")
    );
    let wasm = Wasm::default();
    let mut host = Limited::new(&wasm);
    host.watch = Some(FUNCTION);
    assert_eq!(host.execute(&source), Value::Number(1.0));
    let last = host.polls.load(SeqCst).checked_sub(1).unwrap();

    let wasm = Wasm::default();
    let mut host = Limited::new(&wasm);
    host.watch = Some(FUNCTION);
    host.last = last;
    assert_eq!(host.execute(&source), Value::Number(2.0));
}

/// Cancellation before instantiation must not run the new target's prototype getter.
#[test]
fn stop_instance() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(include_str!("growth_cases/instance.js.in"), bytes = bytes);
    check_stopped_getter(INSTANCE, &source);
    // The nested prototype helper also calls the JS host before requesting the getter.
    check_stopped_getter(PROTOTYPE, &source);
}

fn check_stopped_getter(method: u32, source: &str) {
    let run = |last| {
        let wasm = Wasm::default();
        let mut host = Limited::new(&wasm);
        host.watch = Some(method);
        host.first_only = true;
        host.last = last;
        let value = host.execute(source);
        (value, host.polls.load(SeqCst))
    };
    let (control, polls) = run(usize::MAX);
    assert_eq!(control, Value::Number(2.0));
    let (stopped, _) = run(polls.checked_sub(1).unwrap());
    assert_eq!(stopped, Value::Number(1.0));
}

/// Reject a stopped instance after a reentrant start and retry from an idle checkpoint.
#[test]
fn stop_instance_reply() {
    let bytes = wat(include_str!("growth_cases/instance_reply.wat"));
    let source = format!(
        include_str!("growth_cases/instance_reply.js.in"),
        bytes = bytes
    );
    restore_reply(
        Refusal::Stop(INSTANCE),
        &source,
        include_str!("growth_cases/instance_call.js"),
    );
}

/// Resolving the module after construction can run a guest then getter.
#[test]
fn stop_resolve() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(include_str!("growth_cases/resolve.js.in"), bytes = bytes);
    restore_reply(
        Refusal::Stop(COMPILE),
        &source,
        include_str!("growth_cases/resolve_call.js"),
    );
}

/// A compile callback must acknowledge a module construction before
/// resolution can read the guest then getter. Retry from a paired image.
#[test]
fn compile_rejects_invalid_replies() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(include_str!("growth_cases/resolve.js.in"), bytes = bytes);
    for fault in [
        CompileFault::InstanceStep,
        CompileFault::ExtraState,
        CompileFault::Primitive,
    ] {
        restore_reply(
            Refusal::Compile(fault),
            &source,
            include_str!("growth_cases/resolve_call.js"),
        );
    }
}

fn restore_reply(fault: Refusal, source: &str, request: &str) {
    let policy = conformance_policy();
    let setup = run(jillclimb::compile(
        &Local,
        source,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let code = run(jillclimb::compile(
        &Local,
        request,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut last = None;
    for stopped in [false, true] {
        let wasm = Wasm::default();
        let mut host = Limited::new(&wasm);
        match fault {
            Refusal::Stop(method) => {
                host.watch = Some(method);
                host.last = last.unwrap_or(usize::MAX);
            }
            Refusal::FunctionReply(step) => {
                host.watch = Some(FUNCTION);
                host.reply_step = Some(step);
                host.last = last.unwrap_or(usize::MAX);
            }
            Refusal::CallbackHeader(value) => {
                host.header = stopped.then_some((Registry::Callbacks, value, AtomicUsize::new(0)));
            }
            Refusal::Compile(fault) => host.compile_fault = stopped.then_some(fault),
            Refusal::GlobalStep => host.watch = stopped.then_some(GLOBAL),
            Refusal::IntrinsicPromise => host.pending_reply = stopped,
            Refusal::KeyStep => host.watch = stopped.then_some(OPTION_KEY),
            Refusal::InvalidFlag(flag) => host.invalid_flag = stopped.then_some(flag),
            Refusal::NonString => host.replace_key = stopped.then_some(AtomicBool::new(true)),
        }
        let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
        run(realm.execute(&setup)).unwrap();
        let mut stream = Stream::default();
        let mut data = Output::new(Encoding::Varint);
        let (js, saved) = host
            .bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot_pair(&realm, &mut data, &mut stream)
            .unwrap()
            .into_parts();
        if !stopped {
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
            if matches!(fault, Refusal::Stop(_) | Refusal::FunctionReply(_)) {
                last = Some(host.polls.load(SeqCst).checked_sub(1).unwrap());
            }
            continue;
        }
        // The callback has resumed. An immediate replacement throw
        // from the test host cannot acknowledge a parked native request.
        assert!(matches!(
            run(realm.execute(&code)),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::InvalidState
            ))
        ));

        let fresh = Wasm::default();
        let mut catalog = RestoreCatalog::new(&fresh);
        let target = Limited::new(&fresh);
        let copy = run(jillclimb::Realm::restore(
            &target,
            &policy,
            &js,
            &mut data.input(),
        ))
        .unwrap();
        let restored = run(Bridge::restore(
            &mut catalog,
            policy.clone(),
            Limits::default(),
            &saved,
            &mut Reader(&stream.0),
        ))
        .unwrap();
        *target.bridge.lock().unwrap() = Some(restored.trusted_rebind(&copy, SERVICE).unwrap());
        assert_eq!(run(copy.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Skipping mutability must not silently turn a mutable global into a constant.
#[test]
fn missing_global_mutability() {
    restore_reply(
        Refusal::GlobalStep,
        include_str!("growth_cases/global_descriptor.js"),
        include_str!("growth_cases/global_construct.js"),
    );
}

// An options reply cannot restart a key's completed guest string conversion.
#[test]
fn mismatched_option_key_reply() {
    let bytes = wat(include_str!("cases/characters.wat"));
    let source = format!(include_str!("growth_cases/option_key.js.in"), bytes = bytes);
    restore_reply(
        Refusal::KeyStep,
        &source,
        include_str!("growth_cases/option_call.js"),
    );
}

/// A suspended native request cannot hand off owned promise functions.
#[test]
fn native_reply_cannot_create_promise() {
    let bytes = wat(include_str!("cases/characters.wat"));
    let source = format!(include_str!("growth_cases/option_key.js.in"), bytes = bytes);
    restore_reply(
        Refusal::IntrinsicPromise,
        &source,
        include_str!("growth_cases/option_call.js"),
    );
}

/// A stop while preparing the Web IDL lookup cannot run the builtins getter.
#[test]
fn stop_options() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(include_str!("growth_cases/options.js.in"), bytes = bytes);
    check_stopped_getter(OPTIONS, &source);
}

/// Stop sequence collection before it can observe the iterator method.
#[test]
fn stop_items() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(include_str!("growth_cases/items.js.in"), bytes = bytes);
    check_stopped_getter(ITEMS, &source);
}

/// A substituted mapper result cannot hide the duplicate names that follow it.
#[test]
fn substituted_builtin_name() {
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let source = format!(
        include_str!("growth_cases/substituted_name.js.in"),
        bytes = bytes
    );
    // Neither non-boolean dictionary field can silently disable validation.
    for fault in [
        Refusal::NonString,
        Refusal::InvalidFlag(Flag::Strings),
        Refusal::InvalidFlag(Flag::Duplicate),
    ] {
        restore_reply(fault, &source, include_str!("growth_cases/option_call.js"));
    }
}

/// A stopped string lookup cannot delegate the intrinsic. A retry keeps the lone surrogate.
#[test]
fn stop_string_index() {
    const CHAR_CODE_AT: u32 = 184;
    let bytes = wat(include_str!("growth_cases/string_index.wat"));
    let source = format!(
        include_str!("growth_cases/string_index.js.in"),
        bytes = bytes
    );
    check_stopped_getter(CHAR_CODE_AT, &source);
}

/// Stop before handing off Atomics.notify, then wake one waiter after restore.
#[test]
fn stop_notify() {
    let bytes = wat(include_str!("cases/shared_import.wat"));
    let source = format!(include_str!("growth_cases/notify.js.in"), bytes = bytes);
    restore_reply(
        Refusal::FunctionReply(NOTIFY_VIEW),
        &source,
        include_str!("growth_cases/notify_reply.js"),
    );
}

/// Stopping while preparing the shared view must leave the waiter enrolled.
#[test]
fn stop_notify_view() {
    let bytes = wat(include_str!("cases/shared_import.wat"));
    let mut source = format!(include_str!("growth_cases/notify.js.in"), bytes = bytes);
    source.push_str(include_str!("growth_cases/notify_view.js"));
    let run = |last| {
        let wasm = Wasm::default();
        let mut host = Limited::new(&wasm);
        host.watch = Some(FUNCTION);
        host.first_only = true;
        host.last = last;
        let value = host.execute(&source);
        (value, host.polls.load(SeqCst))
    };
    let (control, polls) = run(usize::MAX);
    assert_eq!(control, Value::Number(0.0));
    let (stopped, _) = run(polls.checked_sub(1).unwrap());
    assert_eq!(stopped, Value::Number(1.0));
}

fn imported_callback() -> String {
    let bytes = wat(include_str!("cases/callback_result_validation.wat"));
    format!(include_str!("growth_cases/callback.js.in"), bytes = bytes)
}

/// Stopping during argument preparation must not run the imported function.
#[test]
fn stop_callback_apply() {
    let mut source = imported_callback();
    source.push_str(include_str!("growth_cases/callback_apply.js"));
    check_stopped_getter(FUNCTION, &source);
}

/// Check before delegating iteration and numeric conversion after a reentrant call.
#[test]
fn stop_callback_items() {
    restore_reply(
        Refusal::FunctionReply(CALLBACK),
        &imported_callback(),
        include_str!("growth_cases/callback_reply.js"),
    );
}

#[test]
fn stop_callback_conversion() {
    restore_reply(
        Refusal::FunctionReply(CALLBACK_ITEMS),
        &imported_callback(),
        include_str!("growth_cases/callback_reply.js"),
    );
}

/// Reusing an invalid index cannot substitute another object or change the destination.
#[test]
fn invalid_extern_index() {
    for index in [
        Value::Number(1.0),
        Value::Number(2.0),
        Value::Number(0.5),
        Value::Number(4_294_967_296.0),
        Value::Undefined,
    ] {
        let wasm = Wasm::default();
        let mut host = Limited::new(&wasm);
        host.header = Some((Registry::ExternIndex, index, AtomicUsize::new(0)));
        let source = include_str!("growth_cases/extern_index.js");
        assert_eq!(host.execute(source), Value::Boolean(true), "{index:?}");
    }
}

/// Repeated staged globals share an ordinal beyond the issued prefix.
#[test]
fn staged_extern_index() {
    let bytes = wat(include_str!("growth_cases/staged_key.wat"));
    let source = format!(include_str!("growth_cases/staged_key.js.in"), bytes = bytes);
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    assert_eq!(host.execute(&source), Value::Boolean(true));
}
