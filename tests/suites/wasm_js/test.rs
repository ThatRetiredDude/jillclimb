//! Opt-in, quota and reentry invariants across both interpreters.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::Ordering::Relaxed;
use std::task::{Context, Poll, Waker};

use jillclimb::{CompileOptions, Program, Realm, Value, compile};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_wasm_host::{Stream, wat};
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb::{Limit, Limits, Resource};

const ROUNDTRIP: &str = r#"(module
 (import "app" "callback" (func $js (result i32)))
 (memory (export "mem") 1 2)
 (func (export "run") (result i32)
     i32.const 0 i32.const 17 i32.store8 call $js)
 (func (export "read") (result i32) i32.const 0 i32.load8_u)
 (func (export "grow") i32.const 1 memory.grow drop)
 (func (export "trap") i32.const 0 i32.const 83 i32.store8 unreachable))"#;

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &conformance_policy(),
    ))
    .unwrap()
}

fn fund<F>(host: &Wasm, task: F) -> F::Output
where
    F: Future + Send,
{
    let mut task = pin!(task);
    loop {
        match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(done) => return done,
            Poll::Pending => {
                let ticket = host.local.pump.request().unwrap();
                ticket.grant(ticket.request().minimum).unwrap();
            }
        }
    }
}

/// Enabling the Wasm API preserves the common JavaScript guest contract.
#[test]
fn shared_language_behavior() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let source = std::fs::read_to_string("tests/conformance/host/behavior.js").unwrap();
    let check = program(&source);
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}

/// A plain JS realm knows nothing about Wasm. One explicit grant installs
/// only the public API and a second realm cannot claim that store.
#[test]
fn explicit_grant() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let plain = Realm::new(&host, &policy);
    let enabled = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(r#"!("__willclimb" in globalThis) && "WebAssembly" in globalThis"#);
    assert_eq!(run(plain.execute(&check)).unwrap(), Value::Boolean(false));
    assert_eq!(run(enabled.execute(&check)).unwrap(), Value::Boolean(true));
    assert!(run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).is_err());
}

/// The private wire protocol distinguishes malformed binaries from invalid
/// requests. Reserved selectors must not alias a command or poison the store.
#[test]
fn bridge_selectors() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let plain = Realm::new(&host, &policy);
    let probe = jillclimb::HostBinding::Function {
        arity: 1,
        service: SERVICE,
    };
    run(plain.install(None, "probe", probe)).unwrap();
    let check = program(
        r#"
        const VALIDATE = 0, PARSE = 1, IMPORT_COUNT = 2, RESERVED = 41;
        const BIND = 99, DEPTH = 140, ABANDON = 141;
        const ALIAS_IF_TRUNCATED = 0x10000 + DEPTH;
        const INVALID_MODULE = -1, INVALID_ARGUMENT = -4;
        const bad = new Uint8Array(), ok = new Uint8Array([0,97,115,109,1,0,0,0]);
        probe(BIND, probe) === 0 &&
        probe(VALIDATE, bad) === 0 && probe(PARSE, bad) === INVALID_MODULE &&
        probe(RESERVED) === INVALID_ARGUMENT &&
        probe(ALIAS_IF_TRUNCATED) === INVALID_ARGUMENT &&
        probe(ABANDON, 1) === INVALID_ARGUMENT && probe(DEPTH) === 0 &&
        probe(VALIDATE, ok) === 1 && probe(IMPORT_COUNT, probe(PARSE, ok)) === 0
        "#,
    );
    assert_eq!(run(plain.execute(&check)).unwrap(), Value::Boolean(true));
}

fn construct_in_realms(source: &str) -> Value {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let create = jillclimb::HostBinding::Function {
        arity: 0,
        service: jillclimb_wasm_js_host::CHILD,
    };
    run(realm.install(None, "child", create)).unwrap();
    run(realm.execute(&program(source))).unwrap()
}

/// Web IDL selects the interface prototype, not Object.prototype,
/// when the new target has no object-valued prototype.
#[test]
fn interface_prototype() {
    let result = with_legacy_callable(
        r#"
        const W = WebAssembly, bytes = new Uint8Array([0,97,115,109,1,0,0,0]);
        const tag = new W.Tag({parameters: []});
        function target() {}
        const cases = [
            [W.Module, [bytes]],
            [W.Instance, [new W.Module(bytes)]],
            [W.Tag, [{parameters: []}]],
            [W.Memory, [{initial: 0}]],
            [W.Table, [{element: "externref", initial: 0}]],
            [W.Global, [{value: "i32"}]],
            [W.Exception, [tag, []]],
        ];
        cases.every(([ctor, args]) => {
            target.prototype = 123;
            const a = Reflect.construct(ctor, args, target);
            const b = Reflect.construct(ctor, args, target.bind(null));
            target.prototype = Object.prototype;
            const c = Reflect.construct(ctor, args, target);
            class Derived extends ctor {}
            const d = new Derived(...args);
            target.prototype = legacy; // typeof reports "undefined" for this host object.
            const e = Reflect.construct(ctor, args, target);
            return Object.getPrototypeOf(e) === legacy &&
                   Object.getPrototypeOf(ctor) === Function.prototype &&
                   d instanceof Derived && d instanceof ctor &&
                   Object.getPrototypeOf(a) === ctor.prototype &&
                   Object.getPrototypeOf(b) === ctor.prototype &&
                   Object.getPrototypeOf(c) === Object.prototype &&
                   Object.getPrototypeOf(ctor.prototype) === Object.prototype;
        })
        "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A host object with `[[IsHTMLDDA]]` is still an options dictionary, not a
/// missing argument or a primitive. Read its members on each conversion.
#[test]
fn legacy_options_dictionary() {
    let result = with_legacy_callable(
        r#"
        const W = WebAssembly, bytes = new Uint8Array([0,97,115,109,1,0,0,0]);
        let log = "";
        Object.defineProperty(legacy, "builtins", {get() { log += "b"; return []; }});
        Object.defineProperty(legacy, "traceStack", {get() { log += "t"; return false; }});
        const valid = W.validate(bytes, legacy);
        const module = new W.Module(bytes, legacy);
        const tag = new W.Tag({parameters: []});
        const ex = new W.Exception(tag, [], legacy);
        valid && module instanceof W.Module && ex.is(tag) && log === "bbt"
        "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Error construction reads the new target's prototype once before message
/// conversion, with or without an object-valued result. Calls remain valid.
#[test]
fn wasm_error_prototype() {
    let result = construct_in_realms(
        r#"
        const W = WebAssembly;
        [W.CompileError, W.LinkError, W.RuntimeError].every(ctor => {
            let log = "";
            const NT = new Proxy(function() {}, { get() { log += "p"; return null; } });
            const message = { toString() { log += "m"; return "why"; } };
            const err = Reflect.construct(ctor, [message, {cause: 42}], NT);
            class Derived extends ctor {}
            return log === "pm" && Object.getPrototypeOf(ctor) === Error &&
                   Object.getPrototypeOf(err) === ctor.prototype &&
                   err.cause === 42 && err.message === "why" && err instanceof Error &&
                   new Derived() instanceof Derived && ctor("x") instanceof ctor &&
                   ctor.prototype.constructor === ctor;
        })
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
}

/// A prototype trap runs in the constructor's global, not in the realm of
/// Reflect.construct. Web IDL argument conversion precedes this single read.
#[test]
fn wasm_prototype_lookup() {
    let result = construct_in_realms(
        r#"
        const w = WebAssembly, g = child();
        const tag = new w.Tag({parameters: ["i32"]});
        let log = "";
        const proto = Object.create(null);
        const get = new Proxy(function() {}, {apply(_, receiver, args) {
            log += Object.getPrototypeOf(args) === Array.prototype ? "p" : "f";
            return proto;
        }});
        const NT = new Proxy(function() {}, {get});
        const params = {get parameters() { log += "a"; return []; }};
        const options = {get traceStack() { log += "o"; return false; }};
        const a = g.Reflect.construct(w.Tag, [params], NT);
        const values = [{valueOf() { log += "v"; return 0; }}];
        const b = g.Reflect.construct(w.Exception, [tag, values, options], NT);
        const c = g.Reflect.construct(w.RuntimeError, [], NT);
        try { g.Reflect.construct(w.Tag, [null], NT); } catch (e) {
            log += e instanceof TypeError ? "t" : "x";
        }
        try { g.Reflect.construct(w.Module, [{}, options], NT); } catch (e) {
            log += e instanceof TypeError ? "t" : "x";
        }
        const rev = Proxy.revocable(function () {}, {get() {rev.revoke(); return 0;}});
        try { g.Reflect.construct(w.Tag, [params], rev.proxy); } catch (e) {
            log += e instanceof TypeError ? "t" : "x";
        }
        if (![a, b, c].every(value => Object.getPrototypeOf(value) === proto)) throw 1;
        log === "apopvpttat"
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
}

/// Conversion checks the buffer-source brand, not its current byte range.
/// Both options and prototype getters may bring an out-of-bounds view back
/// into range. A detached view still supplies an empty byte sequence.
#[test]
fn module_view_after_getters() {
    let result = construct_in_realms(
        r#"
        const W = WebAssembly, b = new ArrayBuffer(10, {maxByteLength: 10});
        const v = new Uint8Array(b, 2, 8), data = new DataView(b, 2, 8);
        function restore() {
            b.resize(10);
            v.set([0,97,115,109,1,0,0,0]);
        }
        b.resize(0);
        const a = new W.Module(v, {get builtins() { restore(); return []; }});
        b.resize(0);
        const target = new Proxy(function () {}, {get() {restore(); return W.Module.prototype;}});
        const c = Reflect.construct(W.Module, [data], target);
        b.transfer();
        let count = 0;
        const options = {get builtins() { count++; return []; }};
        const detached = [v, data].every(view => {
            try { new W.Module(view, options); }
            catch (e) { return e instanceof W.CompileError; }
        });
        detached && count === 2 && a instanceof W.Module && c instanceof W.Module
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
}

/// Even without a second Wasm grant, primitive prototype fallbacks must
/// be realm-local, distinct between interfaces and stable across wrappers.
#[test]
fn wasm_foreign_fallback() {
    let result = construct_in_realms(
        r#"
        const g = child(), W = WebAssembly, proto = Object.getPrototypeOf;
        const target = g.Function();
        target.prototype = 0;
        const proxy = new Proxy(target.bind(null), {get() {return 0;}});
        const tag = proto(Reflect.construct(W.Tag, [{parameters: []}], target));
        const other = proto(Reflect.construct(W.Tag, [{parameters: []}], proxy));
        const error = proto(Reflect.construct(W.LinkError, [], proxy));
        const runtime = proto(Reflect.construct(W.RuntimeError, [], proxy));
        tag === other && tag !== W.Tag.prototype && proto(tag) === g.Object.prototype &&
            error !== runtime && proto(error) === g.Error.prototype &&
            error.name === "LinkError" && runtime.name === "RuntimeError" &&
            !("WebAssembly" in g)
        "#,
    );
    assert_eq!(result, Value::Boolean(true));
}

/// Every refill can suspend while a guest callback or nested invocation is
/// active. A minimum grant resumes the same operation and preserves writes.
#[test]
fn roundtrip() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let mut credit = policy.clone();
    credit.set(Resource::Fuel, Limit::Finite(0));
    credit.set(Resource::MemoryBytes, Limit::Finite(0));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    let test = program(&format!(
        "const bytes = new Uint8Array({:?});\n{}",
        wat(ROUNDTRIP),
        include_str!("roundtrip.js")
    ));
    assert_eq!(
        fund(&wasm, realm.execute(&test)).unwrap(),
        Value::Boolean(true)
    );
}

/// One dispatch unit must not start reading the module. Validation also
/// needs scratch credit even though it will not retain the result.
#[test]
fn parse_admission() {
    use willclimb::module::{Layout, parse_metered};

    let exports: String = (0..128)
        .map(|i| format!(r#"(export "e{i:03}" (func 0))"#))
        .collect();
    let bytes = wat(&format!("(module (func) {exports})"));
    let test = program(&format!("WebAssembly.validate(new Uint8Array({bytes:?}))"));
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        let policy = conformance_policy();
        let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
        let mut credit = policy.clone();
        credit.set(resource, Limit::Finite(0));
        let host = Javascript::new(&wasm, credit, Limits::default());
        let realm = fund(
            &wasm,
            jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
        )
        .unwrap();
        let snapshot = || {
            host.bridge
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .snapshot(&mut Stream::default())
                .unwrap()
                .store
        };
        let mut remaining = Limits::default();
        let start = wasm.local.reservations.load(Relaxed);
        drop(parse_metered(&wasm, &bytes, &mut remaining, &Layout::default()).unwrap());
        let before = wasm.local.reservations.load(Relaxed);
        let initial = snapshot();
        let mut task = pin!(realm.execute(&test));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending(), "{resource:?}");
        if resource == Resource::Fuel {
            let ticket = wasm.local.pump.request().unwrap();
            ticket.grant(std::num::NonZeroUsize::MIN).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(
            wasm.local.reservations.load(Relaxed),
            before,
            "{resource:?}"
        );
        let ticket = wasm.local.pump.request().unwrap();
        assert_eq!(ticket.request().resource, resource);
        ticket.grant(ticket.request().minimum).unwrap();
        assert_eq!(fund(&wasm, task).unwrap(), Value::Boolean(true));
        // The bridge adds one dispatch unit. All parser work and allocation
        // requests must be identical to one fully funded parse.
        let after = snapshot();
        assert_eq!(after.memory, initial.memory);
        assert_eq!(after.fuel - initial.fuel - 1, usize::MAX - remaining.work);
        assert_eq!(
            wasm.local.reservations.load(Relaxed) - before,
            before - start
        );
    }
}

/// Validation and rejected construction inspect imports but never publish
/// a module, even when the binary parses and a builtin has the wrong type.
#[test]
fn validate_with_options_does_not_retain_modules() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let mut credit = policy.clone();
    credit.set(Resource::Fuel, Limit::Finite(0));
    credit.set(Resource::MemoryBytes, Limit::Finite(0));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    let snapshot = || {
        host.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot(&mut Stream::default())
            .unwrap()
    };
    let valid = wat(r#"(module
        (import "wasm:js-string" "length" (func (param externref) (result i32)))
        (import "strings" "a" (global externref)))"#);
    let invalid = wat(r#"(module
        (import "wasm:js-string" "length" (func (result i32)))
        (import "strings" "a" (global (mut externref))))"#);
    let check = program(&format!(
        r#"
        const good = new Uint8Array({valid:?}), bad = new Uint8Array({invalid:?});
        for (const options of [{{builtins: ["js-string"]}}, {{importedStringConstants: "strings"}}]) {{
            for (let i = 0; i < 3; ++i) {{
                if (!WebAssembly.validate(good, options) || WebAssembly.validate(bad, options)) throw i;
            }}
        }}
        for (const options of [{{builtins: ["js-string"]}},
                               {{importedStringConstants: "strings"}},
                               {{builtins: ["js-string", "js-string"]}}]) {{
            try {{ new WebAssembly.Module(bad, options); throw 1; }}
            catch (error) {{
                if (!(error instanceof WebAssembly.CompileError) ||
                    error.message !== "incompatible WebAssembly built-in") throw error;
            }}
        }}
        WebAssembly.validate(bad)
        "#
    ));
    let before = snapshot();
    assert_eq!(
        fund(&wasm, realm.execute(&check)).unwrap(),
        Value::Boolean(true)
    );
    let after = snapshot();
    assert!(after.store.fuel > before.store.fuel);
    assert_eq!(after.modules, before.modules);
    assert_eq!(after.store.memory, before.store.memory);
    assert_eq!(after.bytes, before.bytes);
}

/// A hard instance limit is a catchable bounds error. Neither the realm
/// nor earlier instances should be lost when another constructor fails.
#[test]
fn instance_admission() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let mut credit = policy.clone();
    // One instance for JSTag, one for the guest.
    credit.set(Resource::Modules, Limit::Finite(2));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(r#"(module (func (export "read") (result i32) i32.const 42))"#);
    let test = program(&format!(
        r#"
        const m = new WebAssembly.Module(new Uint8Array({bytes:?}));
        const first = new WebAssembly.Instance(m);
        for (const create of [() => new WebAssembly.Instance(m),
                              () => new WebAssembly.Global({{value: "i32"}})]) {{
            try {{ create(); throw 1; }} catch (e) {{ if (!(e instanceof RangeError)) throw e; }}
        }}
        first.exports.read()
        "#
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Number(42.0));
}

/// The JS profile counts repeated locals plus parameters, enforces runtime
/// growth limits inside guest code and accepts multiple memories.
#[test]
fn embedding_limits() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    for (input, accepted) in [
        (
            format!(
                "(module (func (param i32)(local {})))",
                "i32 ".repeat(49_999)
            ),
            true,
        ),
        (
            format!(
                "(module (func (param i32)(local {})))",
                "i32 ".repeat(50_000)
            ),
            false,
        ),
        (
            format!("(module (type (func (result {}))))", "i32 ".repeat(1001)),
            false,
        ),
        (format!("(module {})", "(memory 0)".repeat(100)), true),
        (format!("(module {})", "(memory 0)".repeat(101)), false),
        ("(module (memory i64 0 137438953472))".into(), false),
        ("(module (table 10000000 funcref))".into(), true),
        ("(module (table 10000001 funcref))".into(), false),
    ] {
        let test = program(&format!(
            "WebAssembly.validate(new Uint8Array({:?}))",
            wat(&input)
        ));
        assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(accepted));
    }
    let input = wat(r#"(module (table 0 funcref)(memory i64 0)
      (func (export "check") (result i32 i64)
        ref.null func i32.const 10000001 table.grow 0
        i64.const 262145 memory.grow))"#);
    let test = program(&format!(
        "const [a,b] = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({input:?}))).exports.check(); a === -1 && b === -1n"
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Replacing guest intrinsics must never expose the private store service.
#[test]
fn poisoned_intrinsics() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(&format!(
        "const bytes = new Uint8Array({:?});\n{}",
        wat(ROUNDTRIP),
        include_str!("poison.js")
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Shared imports retain their type, and both engines see atomic writes through
/// every alias of a memory before and after growth. This agent cannot block.
#[test]
fn shared_memory() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let shared = wat(r#"(module
        (import "m" "mem" (memory 1 2 shared))
        (func (export "add") (param i32) (result i32)
            atomic.fence local.get 0 i32.const 1 i32.atomic.rmw.add)
        (func (export "cas") (param i64 i64) (result i64)
            i32.const 0 local.get 0 local.get 1 i64.atomic.rmw8.cmpxchg_u)
        (func (export "wait") (result i32)
            i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32)
        (func (export "notify") (result i32)
            i32.const 0 i32.const 1 memory.atomic.notify)
        (func (export "grow") (result i32) i32.const 1 memory.grow))"#);
    let defined = wat(r#"(module (memory (export "mem") 1 2 shared))"#);
    let invalid = wat("(module (memory 1) (func i32.const 0 i32.atomic.load align=1 drop))");
    let test = program(&format!(
        "const inputs = [{shared:?},{defined:?},{invalid:?}];\n{}",
        include_str!("shared.js")
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// If the language call limit interrupts creation, the next read must not
/// reuse a wrapper without the native identity needed for the reverse trip.
#[test]
fn interrupted_wrapper() {
    let bytes = wat(r#"(module
            (type $item (struct))
            (table (export "items") 1 (ref null $item))
            (func $init i32.const 0 struct.new $item table.set)
            (start $init))"#);
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let source = format!(
        "const bytes = new Uint8Array({bytes:?});\n{}",
        r"
        const {items} = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
        let attempts = 0, item;
        function read() {
            try { read(); } catch (e) { if (!(e instanceof RangeError)) throw e; }
            if (item === undefined) {
                ++attempts;
                item = items.get(0);
            }
        }
        read();
        if (attempts < 2 || item === null || items.get(0) !== item) throw 1;
        let valid = true;
        try { items.set(0, item); }
        catch (e) {
            if (!(e instanceof TypeError)) throw e;
            valid = false;
        }
        valid
        ",
    );
    assert_eq!(
        run(realm.execute(&program(&source))).unwrap(),
        Value::Boolean(true)
    );
}

/// Each exposed memory accumulates its own writes. Bulk operations, unaligned
/// scalar and lane stores before a trap must survive the next transition.
#[test]
fn exposed_memory_ranges() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let input = wat(r#"(module
        (memory $a (export "a") 1)
        (memory $b (export "b") 1)
        (data $d "XY")
        (func (export "copy")
            i32.const 65534 i32.const 0 i32.const 2 memory.init $b $d
            i32.const 3 i32.const 8 i32.const 2 memory.copy $b $a
            i32.const 4 i32.const 3 i32.const 2 memory.copy $b $b
            i32.const 12 i32.const 17 i32.const 2 memory.fill $a)
        (func (export "trap")
            i32.const 3 i32.const 0x1234 i32.store16 $a
            i32.const 65535 v128.const i32x4 99 0 0 0 v128.store8_lane $a 0
            unreachable))"#);
    let source = format!(
        r#"const e = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({input:?}))).exports;
           const a = new Uint8Array(e.a.buffer), b = new Uint8Array(e.b.buffer);
           a.set([1, 2], 8);
           e.copy();
           new DataView(a.buffer).setUint8(9, 7);
           e.copy();
           let trapped = false;
           try {{ e.trap(); }} catch (err) {{ trapped = err instanceof WebAssembly.RuntimeError; }}
           trapped && b[65534] === 88 && b[65535] === 89 &&
           b[3] === 1 && b[4] === 1 && b[5] === 7 &&
           a[3] === 52 && a[4] === 18 && a[9] === 7 &&
           a[12] === 17 && a[13] === 17 && a[65535] === 99"#
    );
    assert_eq!(
        run(realm.execute(&program(&source))).unwrap(),
        Value::Boolean(true)
    );
}

/// All seven integer atomic widths return the old low bits, wrap writes at
/// that width and zero-extend narrow loads. Unshared storage is legal too.
#[test]
fn integer_atomics() {
    use std::fmt::Write as _;

    let mut body = String::from(r#"(module (memory 1) (func (export "check")"#);
    for (ty, width, max) in [
        ("i32", "", -1_i64),
        ("i64", "", -1),
        ("i32", "8", 255),
        ("i32", "16", 65535),
        ("i64", "8", 255),
        ("i64", "16", 65535),
        ("i64", "32", 4_294_967_295),
    ] {
        let unsigned = if width.is_empty() { "" } else { "_u" };
        writeln!(body, " i32.const 0 {ty}.const -1 {ty}.atomic.store{width}").unwrap();
        for (op, arg, old) in [
            ("add", 2, max),
            ("or", 6, 1),
            ("xor", 2, 7),
            ("and", 6, 5),
            ("sub", 5, 4),
            ("xchg", 21, max),
        ] {
            writeln!(
                body,
                "i32.const 0 {ty}.const {arg} {ty}.atomic.rmw{width}.{op}{unsigned} \
                {ty}.const {old} {ty}.ne if unreachable end"
            )
            .unwrap();
        }
        writeln!(body, "i32.const 0 {ty}.const 21 {ty}.const -1 {ty}.atomic.rmw{width}.cmpxchg{unsigned} \
            {ty}.const 21 {ty}.ne if unreachable end \
            i32.const 0 {ty}.atomic.load{width}{unsigned} {ty}.const {max} {ty}.ne if unreachable end").unwrap();
    }
    body.push_str("))");
    let bytes = wat(&body);
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(&format!(
        "new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({bytes:?}))).exports.check()"
    ));
    run(realm.execute(&check)).unwrap();
}

/// Promise-returning methods inherit from `Function.prototype`, not
/// `AsyncFunction.prototype`.
#[test]
fn promise_method_prototypes() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat("(module)");
    let test = program(&format!(
        r#"const bytes = new Uint8Array({bytes:?});
           [WebAssembly.compile, WebAssembly.instantiate].filter(method =>
               method(bytes) instanceof Promise &&
               Object.getPrototypeOf(method) === Function.prototype
           ).length"#
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Number(2.0));
}

fn check_gc_objects(body: &str) {
    let bytes = wat(r#"(module
        (type $s (struct))
        (type $a (array i32))
        (func (export "object") (result (ref $s)) struct.new_default $s)
        (func (export "array") (result (ref $a)) i32.const 1 array.new_default $a))"#);
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let child = jillclimb::HostBinding::Function {
        arity: 0,
        service: jillclimb_wasm_js_host::CHILD,
    };
    run(realm.install(None, "child", child)).unwrap();
    let code = program(&format!(
        r#"
        const module = new WebAssembly.Module(new Uint8Array({bytes:?}));
        const exports = new WebAssembly.Instance(module).exports;
        const other = child();
        const check = other.Function("value", `
            function rejected(operation) {{
                try {{ operation(); }}
                catch (error) {{ return Object.getPrototypeOf(error) === TypeError.prototype; }}
                return false;
            }}
            {body}
        `);
        other.TypeError !== TypeError && check(exports.object()) && check(exports.array())
        "#
    ));
    assert_eq!(
        run(realm.execute(&code)).unwrap(),
        Value::Boolean(true),
        "{body}"
    );
}

/// Sloppy assignment and deletion throw the executing realm's intrinsic error.
#[test]
fn gc_mutation_errors() {
    check_gc_objects(r#"return rejected(() => value.x = 1) && rejected(() => delete value.x);"#);
}

/// Bound calls must not expose the bridge's private error prototype either.
#[test]
fn gc_bound_mutation_errors() {
    check_gc_objects(
        r#"return rejected(Reflect.deleteProperty.bind(null, value, 0)) &&
                  rejected(Reflect.set.bind(null, value, 0, 1));"#,
    );
}

/// Even a no-op prototype update fails on an exported GC object.
#[test]
fn gc_prototype() {
    check_gc_objects(
        r#"return Object.getPrototypeOf(value) === null &&
                  Reflect.setPrototypeOf(value, null) === false &&
                  Reflect.setPrototypeOf(value, {}) === false &&
                  rejected(() => Object.setPrototypeOf(value, null));"#,
    );
}

/// `Reflect.preventExtensions` returns false; `Object.preventExtensions` throws.
#[test]
fn gc_prevent_extensions() {
    check_gc_objects(
        r#"return !Reflect.isExtensible(value) &&
                  Reflect.preventExtensions(value) === false &&
                  rejected(() => Object.preventExtensions(value));"#,
    );
}

/// Without an embedding policy, JS validation and descriptor construction
/// accept Core-valid memory counts and address ranges above the web profile.
#[test]
fn unrestricted_embedding() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(&format!("(module {})", "(memory 0)".repeat(101)));
    let test = program(&format!(
        r#"const mem = new WebAssembly.Memory({{address:"i64",initial:0n,maximum:137438953472n}});
           mem.grow(1n) === 0n && WebAssembly.validate(new Uint8Array({bytes:?}))"#
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// JS constructors and growth both respect per-store live size bounds.
#[test]
fn live_limits() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::EmbeddingLimits {
        memory_pages: 1,
        table_elements: 1,
        ..Default::default()
    });
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(
        r#"
        function reject(run) {
            try { run(); } catch (err) { if (err instanceof RangeError) return; throw err; }
            throw new Error("Exceeded host limit");
        }
        const memory = n => new WebAssembly.Memory({initial:n, maximum:2});
        const table = n => new WebAssembly.Table({initial:n, maximum:2, element:"externref"});
        reject(() => memory(2));
        reject(() => table(2));
        const mem = memory(0), tab = table(0);
        mem.grow(1);
        tab.grow(1, 42);
        reject(() => mem.grow(1));
        reject(() => tab.grow(1));
        reject(() => tab.set(1, 0));
        mem.buffer.byteLength === 65536 && tab.length === 1 && tab.get(0) === 42
        "#,
    );
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Neither a cache image nor a validated module from a permissive store
/// bypasses module size or syntax bounds chosen by the receiving host.
#[test]
fn module_admission() {
    use willclimb::{
        CacheError, EmbeddingLimits, Error, ParseError, Store, export_cache, import_cache, parse,
    };
    let limits = Limits::default();
    assert_eq!((limits.bytes, limits.work), (usize::MAX, usize::MAX));
    let bytes = wat("(module (func (param i32)))");
    let wasm = Wasm::default();
    let module = parse(&wasm, &bytes, limits).unwrap();
    let cached = export_cache(&module);
    let exact = EmbeddingLimits {
        module_bytes: bytes.len(),
        locals: 1,
        ..Default::default()
    };
    for bounds in [
        EmbeddingLimits {
            module_bytes: 0,
            ..exact
        },
        EmbeddingLimits { locals: 0, ..exact },
        EmbeddingLimits {
            function_bytes: 0,
            ..exact
        },
    ] {
        let other = Wasm::with_limits(bounds);
        assert_eq!(
            parse(&other, &bytes, limits).err(),
            Some(ParseError::Disallowed)
        );
        assert_eq!(
            import_cache(&other, &bytes, &cached, limits).err(),
            Some(CacheError::Module(ParseError::Disallowed))
        );
        let mut store = Store::new(&other, conformance_policy());
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::Limit(Resource::Modules))
        );
    }
    let other = Wasm::with_limits(exact);
    import_cache(&other, &bytes, &cached, limits).unwrap();
}

/// Each syntax limit can be set independently, including disabling an
/// individual construct by setting its bound to zero.
#[test]
fn syntax_limits() {
    use willclimb::{EmbeddingLimits, parse};
    let wasm = Wasm::default();
    let bytes = wat(r#"(module
        (type $base (sub (struct (field i32))))
        (type $child (sub $base (struct (field i32))))
        (type $array (array i32))
        (import "env" "call" (func))
        (func (export "f") (param i32) (result i32)
            i32.const 0 array.new_fixed $array 1 drop local.get 0)
        (global i32 (i32.const 0))
        (tag (param i32))
        (table 1 funcref)
        (elem (i32.const 0) func 0)
        (memory 0 1)
        (data "x"))"#);
    let module = parse(&wasm, &bytes, Limits::default()).unwrap();
    assert!(module.admitted(&Wasm::with_limits(EmbeddingLimits::default())));
    let deny: &[fn(&mut EmbeddingLimits)] = &[
        |l| l.types = 0,
        |l| l.recursion_groups = 0,
        |l| l.subtype_depth = 0,
        |l| l.struct_fields = 0,
        |l| l.functions = 0,
        |l| l.imports = 0,
        |l| l.exports = 0,
        |l| l.globals = 0,
        |l| l.tags = 0,
        |l| l.parameters = 0,
        |l| l.results = 0,
        |l| l.fixed_array_elements = 0,
        |l| l.tables = 0,
        |l| l.memories = 0,
        |l| l.data_segments = 0,
        |l| l.table_minimum = 0,
        |l| l.segment_elements = 0,
        |l| l.declared_memory_pages = 0,
    ];
    for set in deny {
        let mut limits = EmbeddingLimits::default();
        set(&mut limits);
        assert!(!module.admitted(&Wasm::with_limits(limits)), "{limits:?}");
    }
}

/// The callback service can refuse a nested Wasm-to-JS call before dispatch.
#[test]
fn callback_admission() {
    use jillclimb::{ExecutionError, Fault};
    use jillclimb_wasm_js_host::Error;
    use willclimb::{Error as WasmError, HostError};

    let bytes = wat(r#"(module
      (import "app" "call" (func $callback (result i32)))
      (func (export "call") (result i32) call $callback))"#);
    let code = program(&format!(
        r#"
        const mod = new WebAssembly.Module(new Uint8Array({bytes:?}));
        let count = 0;
        const inst = new WebAssembly.Instance(mod, {{app: {{
            call() {{ return ++count === 1 ? inst.exports.call() : 42; }}
        }}}});
        inst.exports.call()
        "#
    ));
    for n in [0, 1, 2, usize::MAX] {
        let policy = conformance_policy();
        let mut wasm = Wasm::default();
        wasm.max_callbacks = Some(n);
        let js = Javascript::new(&wasm, policy.clone(), Limits::default());
        let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
        let result = run(realm.execute(&code));
        if n < 2 {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::Host(Error::Wasm(
                    WasmError::Host(HostError::Denied)
                ))))
            ));
        } else {
            assert_eq!(result.unwrap(), Value::Number(42.0));
        }
    }
}

/// A reference of the right general kind but the wrong signature fails
/// inside the import adapter, before later results and Wasm cleanup run.
#[test]
fn callback_result_validation() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(r#"(module
        (type $expected (func))
        (import "app" "call" (func $callback (result (ref null $expected) i32)))
        (func (export "good") (type $expected))
        (func (export "bad") (param i32))
        (func (export "test") (result i32)
            (block $caught
                (try_table (catch_all $caught)
                    call $callback drop drop i32.const 0 return))
            i32.const 1))"#);
    let code = program(&format!(
        r#"
        let calls = 0, conversions = 0, answer;
        const later = {{ valueOf() {{ conversions++; return 0; }} }};
        const mod = new WebAssembly.Module(new Uint8Array({bytes:?}));
        const e = new WebAssembly.Instance(mod, {{app: {{
            call() {{ calls++; return [answer, later]; }}
        }}}}).exports;
        answer = e.good;
        const ok = e.test();
        answer = e.bad;
        let caught;
        try {{ caught = e.test(); }} catch (e) {{ caught = -1; }}
        answer = null;
        ok === 0 && caught === 1 && e.test() === 0 && calls === 3 && conversions === 2
        "#
    ));
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

fn concrete_refs(script: &str) {
    let bytes = wat(r#"(module
        (type $unit (func))
        (type $base (sub (struct (field i32))))
        (type $child (sub $base (struct (field i32) (field i32))))
        (type $other (struct (field i64)))
        (func (export "child") (result (ref $child)) struct.new_default $child)
        (func (export "other") (result (ref $other)) struct.new_default $other)
        (func (export "accept") (param (ref $base) i32))
        (func (export "good") (type $unit))
        (func (export "bad") (param i32))
        (func (export "take") (param (ref null $unit) i32))
        (tag (export "tag") (param (ref null $unit) i32))
        (table (export "tab") i64 1 (ref null $unit)))"#);
    let code = program(&format!(
        r#"
        const mod = new WebAssembly.Module(new Uint8Array({bytes:?}));
        const {{good, bad, take, tag, tab}} = new WebAssembly.Instance(mod).exports;
        let count = 0;
        const later = {{ valueOf() {{ count++; return 42; }} }};
        function rejects(f, error) {{
            try {{ f(); }} catch (e) {{ return e instanceof error; }}
            return false;
        }}
        {script}
        "#
    ));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// A mismatched function signature blocks subsequent argument conversions.
#[test]
fn concrete_argument() {
    concrete_refs(
        r#"
        take(good, later);
        take(null, later);
        count === 2 && rejects(() => take({}, later), TypeError)
            && rejects(() => take(bad, later), TypeError) && count === 2
        "#,
    );
}

/// Exported objects match their declared supertypes across instances, not just their kind.
#[test]
fn concrete_subtype() {
    concrete_refs(
        r#"
        const {accept} = new WebAssembly.Instance(mod).exports;
        const {child, other} = new WebAssembly.Instance(mod).exports;
        accept(child(), later);
        count === 1 && rejects(() => accept(other(), later), TypeError) && count === 1
        "#,
    );
}

/// A bad payload reference stops before coercing a later payload element.
#[test]
fn concrete_payload() {
    concrete_refs(
        r#"
        const ex = new WebAssembly.Exception(tag, [good, later]);
        ex.getArg(tag, 0) === good && ex.getArg(tag, 1) === 42 && count === 1
            && rejects(() => new WebAssembly.Exception(tag, [bad, later]), TypeError)
            && count === 1
        "#,
    );
}

/// An invalid element is rejected even when the table64 size is unrepresentable.
#[test]
fn concrete_table() {
    concrete_refs(
        r#"
        const large = 2n ** 53n;
        tab.set(0n, good);
        const bounds = rejects(() => tab.grow(large, good), RangeError);
        const grow = rejects(() => tab.grow(large, bad), TypeError);
        const set = rejects(() => tab.set(large, bad), TypeError);
        bounds && grow && set && tab.length === 1n && tab.get(0n) === good
        "#,
    );
}

/// Imported callbacks use the callable's realm for argument lists, implicit
/// coercions and adapter errors, without trusting the guest's global bindings.
#[test]
fn callback_realm() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    run(realm.install(
        None,
        "child",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: jillclimb_wasm_js_host::CHILD,
        },
    ))
    .unwrap();
    let bytes = wat(r#"(module
        (type $expected (func))
        (import "app" "num" (func $num (param i32) (result f64)))
        (import "app" "big" (func $big (result i64)))
        (import "app" "pair" (func $pair (result i32 i32)))
        (import "app" "ref" (func $ref (result (ref null $expected))))
        (import "app" "simd" (func $simd (result v128)))
        (func (export "number") (result f64) i32.const 42 call $num)
        (func (export "big") call $big drop)
        (func (export "pair") call $pair drop drop)
        (func (export "ref") call $ref drop)
        (func (export "simd") call $simd drop))"#);
    let code = program(&format!(
        r#"
        const mod = new WebAssembly.Module(new Uint8Array({bytes:?}));
        {}
        "#,
        include_str!("callbacks.js")
    ));
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(0.0));
}

/// A callback interrupted between native suspension and dispatch must
/// never receive a reply intended for an earlier invocation.
#[test]
fn interrupted_callback() {
    interrupted_entry("call $nested", "return 40");
}

/// A thrown reply must unwind the caller's handlers, not those of the
/// deepest interrupted callback.
#[test]
fn interrupted_throw() {
    interrupted_entry("call $nested", "throw 40");
}

/// A shared notification also suspends the current native invocation.
#[test]
fn interrupted_notification() {
    interrupted_entry("i32.const 0 i32.const 50 memory.atomic.notify", "return 40");
}

fn interrupted_entry(step: &str, reply: &str) {
    let bytes = wat(&format!(
        r#"(module
          (import "" "outer" (func $outer (result i32)))
          (import "" "nested" (func $nested (result i32)))
          (memory (export "mem") 1 1 shared)
          (func (export "outer") (result i32)
            try (result i32) call $outer catch_all i32.const 40 end
            i32.const 2 i32.add)
          (func (export "inner") (result i32)
            try (result i32) {step} catch_all i32.const 40 end
            i32.const 10 i32.add))"#
    ));
    // Probe both sides of the catchable call limit without assuming how
    // many frames the bridge or an exposed memory refresh will consume.
    let code = program(&format!(
        r#"
        const mod = new WebAssembly.Module(new Uint8Array({bytes:?}));
        let attempts = 0, failures = 0, successes = 0;
        function probe() {{
            try {{ probe(); }} catch (e) {{ if (!(e instanceof RangeError)) throw e; }}
            if (attempts++ < 24) {{
                try {{ x.inner(); successes++; }}
                catch (e) {{ if (!(e instanceof RangeError)) throw e; failures++; }}
            }}
        }}
        const x = new WebAssembly.Instance(mod, {{"": {{
            outer() {{ probe(); {reply}; }},
            nested() {{ return 0; }}
        }}}}).exports;
        // An exposed memory adds stack checks before native entry. Probe
        // both paths so an interrupted reply cannot hide behind those checks.
        const first = x.outer() === 42 && failures && successes;
        x.mem.buffer;
        attempts = failures = successes = 0;
        const result = x.outer();
        first && failures && successes && result
        "#
    ));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(42.0));
    host.bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .snapshot(&mut Stream::default())
        .unwrap();
}

fn with_legacy_callable(
    source: &str,
) -> Result<Value, jillclimb::ExecutionError<jillclimb_wasm_js_host::Error>> {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let binding = jillclimb::HostBinding::HtmlDda {
        service: jillclimb::ExtensionId::new(0),
    };
    run(realm.install(None, "legacy", binding)).unwrap();
    run(realm.execute(&program(source)))
}

/// `ToBigInt` must reject a Number returned by an HTMLDDA object's `valueOf`.
#[test]
fn wide_size_rejects_number() {
    let result = with_legacy_callable(
        r#"
        let calls = 0, rejected = false;
        const m = new WebAssembly.Memory({address: "i64", initial: 0n});
        legacy.valueOf = () => { calls++; return 0; };
        try { m.grow(legacy); } catch (e) { rejected = e instanceof TypeError; }
        rejected && calls === 1
        "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// An HTMLDDA result from `@@toPrimitive` is an object, not a second
/// conversion target. Ordinary `valueOf` instead falls through to `toString`.
#[test]
fn wide_index_rejects_object_result() {
    let result = with_legacy_callable(
        r#"
        const t = new WebAssembly.Table({address: "i64", element: "externref", initial: 1n});
        let calls = 0, rejected = false;
        legacy.valueOf = () => { calls++; return 0n; };
        try { t.set({[Symbol.toPrimitive]() { return legacy; }}, 1); }
        catch (e) { rejected = e instanceof TypeError; }
        t.set({valueOf() { return legacy; }, toString() { return "0"; }}, 2);
        rejected && calls === 0 && t.get(0n) === 2
        "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A callable HTMLDDA `valueOf` must reach the host even if its service is
/// unavailable. Falling through to `toString` would mask the missing grant.
#[test]
fn wide_index_calls_legacy_method() {
    use jillclimb::{Capability, ExecutionError, Fault};

    let result = with_legacy_callable(
        r#"
        const t = new WebAssembly.Table({address: "i64", element: "externref", initial: 1n});
        t.get({valueOf: legacy, toString() { return "0"; }});
        "#,
    );
    assert!(matches!(
        result,
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
}

/// A function reference first exposed to a callback acquires its realm.
/// Later exposures reuse that function, even when they cross back.
#[test]
fn callback_function_realm() {
    let bytes = wat(r#"(module
        (import "app" "cb" (func $cb (param funcref funcref funcref funcref)))
        (tag $tag)
        (func $trap unreachable)
        (func $exception throw $tag)
        (func $outer (export "outer") (result i32) i32.const 17)
        (func $inner (param f64) (result f64 funcref) local.get 0 ref.func $nested)
        (func $nested (param i64) (result i64) local.get 0)
        (elem declare func $inner $nested $trap $exception)
        (func (export "go")
            ref.func $inner ref.func $outer ref.func $trap ref.func $exception call $cb)
        (func (export "get") (result funcref) ref.func $inner))"#);
    let result = construct_in_realms(&format!(
        r#"
        const c = child();
        const cb = c.eval("(...args) => {{ globalThis.refs = args; }}");
        const fnProto = c.Function.prototype, arrProto = c.Array.prototype;
        const errorProto = c.TypeError.prototype;
        const poison = () => {{ throw "poisoned"; }};
        const error = c.Error.prototype, object = c.Object.prototype;
        c.Function = c.Array = c.TypeError = c.Proxy = c.Error = poison;
        const module = new WebAssembly.Module(new Uint8Array({bytes:?}));
        const e = new WebAssembly.Instance(module, {{app: {{cb}}}}).exports;
        e.go();
        const [first, existing, trap, exception] = c.refs;
        const pair = first(3), next = pair[1];
        function throwsHere(fn, arg) {{
          try {{ fn(arg); }} catch (e) {{ return Object.getPrototypeOf(e) === errorProto; }}
          return false;
        }}
        let failures = 0;
        if (Object.getPrototypeOf(first) !== fnProto) failures |= 1;
        if (existing !== e.outer || Object.getPrototypeOf(e.outer) !== Function.prototype) failures |= 2;
        if (pair[0] !== 3 || Object.getPrototypeOf(pair) !== arrProto) failures |= 4;
        if (Object.getPrototypeOf(next) !== fnProto || next(12n) !== 12n) failures |= 8;
        if (!throwsHere(first, Symbol()) || !throwsHere(next, 2)) failures |= 16;
        if (first.constructor("return globalThis")() !== c) failures |= 32;
        e.go();
        if (first !== c.refs[0] || first !== e.get() || first(0)[1] !== next) failures |= 64;
        try {{ trap(); failures |= 128; }} catch (e) {{
          if (e.name !== "RuntimeError" ||
              Object.getPrototypeOf(Object.getPrototypeOf(e)) !== error) failures |= 256;
        }}
        try {{ exception(); failures |= 512; }} catch (e) {{
          if (Object.getPrototypeOf(Object.getPrototypeOf(e)) !== object) failures |= 1024;
        }}
        failures
        "#
    ));
    assert_eq!(result, Value::Number(0.0));
}
