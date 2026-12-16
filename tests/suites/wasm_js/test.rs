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
