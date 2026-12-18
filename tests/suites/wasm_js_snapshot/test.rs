//! The JS heap and Wasm store must come from a single authenticated capture.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Realm, Value, compile};
use jillclimb_extension_wasm::{Bridge, Checkpoint, SnapshotError};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_wasm_host::{Reader, Saved, Stream, wat};
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb::{Error, Limit, Limits, Resource};

const MODULE: &str = r#"(module
    (import "js" "effect" (func $effect (param i32) (result i32)))
    (memory (export "mem") 1)
    (func $start (drop (call $effect (i32.const 0))))
    (start $start)
    (func (export "plus") (result i32)
      (call $effect (i32.load8_u (i32.const 9)))))"#;

const TABLE_IMPORT: &str = r#"
    const table = new WebAssembly.Table({element:"externref", initial:1});
    const get = table.get.bind(table, {valueOf: eval.bind(null, "import('dep'); 0")});
    get
"#;

fn capture(host: &Javascript<'_>) -> (Checkpoint, Stream) {
    let mut stream = Stream::default();
    let checkpoint = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .snapshot(&mut stream)
        .unwrap();
    (checkpoint, stream)
}

/// Link failures retain no JS reference keys. Successful imports share
/// identity, including a value first interned by a nested instantiation.
#[test]
fn external_import_keys() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(r#"(module
        (import "" "x" (global externref))
        (import "" "y" (global externref))
        (export "x" (global 0)) (export "y" (global 1)))"#);
    let code = format!(
        r#"
        var W = WebAssembly, mod = new W.Module(new Uint8Array({bytes:?}));
        function make(imports) {{ return new W.Instance(mod, {{"":imports}}).exports; }}
        try {{ make({{x: {{}}, y: new W.Global({{value: "i32"}})}}); }}
        catch (e) {{ if (!(e instanceof W.LinkError)) throw e; }}
        var x = {{}}, y = {{}}, inside;
        var outside = make({{x, get y() {{
            inside = make({{x, y:x}});
            return y;
        }} }});
        inside.x.value === x && inside.y.value === x &&
            outside.x.value === x && outside.y.value === y
        "#
    );
    let program = run(compile(&Local, &code, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let (_, stream) = capture(&js);
    let keys: Vec<_> = stream
        .0
        .iter()
        .filter_map(|record| match record {
            Saved::Value(willclimb::Value::Ref(willclimb::Reference::Extern(key))) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [0, 0, 0, 1]);
}

/// Failed import reads and failed links consume no callback keys. A successful
/// instance created by a getter keeps its own callback and global across restore.
#[test]
fn failed_imports_leave_nested_callbacks_intact() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(r#"(module
        (import "js" "f" (func $f (param i32) (result i32)))
        (import "js" "g" (global $g i32))
        (func (export "read") (result i32) (call $f (global.get $g))))"#);
    let setup = format!(
        r#"
        var W = WebAssembly, mod = new W.Module(new Uint8Array({bytes:?}));
        function make(js) {{ return new W.Instance(mod, {{js}}).exports.read; }}
        var first = make({{f: x => x + 1, g: 10}}), nested, marker = {{}};
        try {{
            make({{f: () => -1, get g() {{
                nested = make({{f: x => x + 2, g: 20}});
                throw marker;
            }}}});
            throw new Error("expected a getter exception");
        }} catch (e) {{ if (e !== marker) throw e; }}
        var wrong = new W.Global({{value: "i32", mutable: true}}, 0);
        try {{
            make({{f: () => -2, g: wrong}});
            throw new Error("expected a link error");
        }} catch (e) {{ if (!(e instanceof W.LinkError)) throw e; }}
        var last = make({{f: x => x + 3, g: 30}});
    "#
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let keys: Vec<_> = stream
        .0
        .iter()
        .filter_map(|record| match record {
            Saved::Binding(willclimb::Extern::Host(key)) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [keys[0], keys[0] + 1, keys[0] + 2]);

    let fresh = Wasm::default();
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &fresh,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge);
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    saved.trusted_rebind(&resumed, SERVICE).unwrap();
    let read = "if (first() !== 11 || nested() !== 22 || last() !== 33) throw 1;";
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&check)).unwrap();
    run(resumed.execute(&check)).unwrap();
}

/// Restoring code never reruns start, and keeps the JS callback, externref
/// identity, uninstantiated code, pending writes and shared waiters intact.
/// Further growth preserves old shared prefixes and detaches private views.
#[test]
fn paired_restore() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(MODULE);
    let setup = format!(
        r#"
        var W = WebAssembly, calls = 0, obj = {{}};
        var mod = new W.Module(new Uint8Array({bytes:?}));
        var bindings = {{js:{{effect(v) {{ calls++; return v + calls; }}}}}};
        var inst = new W.Instance(mod, bindings);
        var glob = new W.Global({{value:"externref"}}, obj);
        var unused = new W.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
        var array = new Uint8Array(inst.exports.mem.buffer);
        var shared = new W.Memory({{shared:true,initial:1,maximum:3}});
        var before = new Int32Array(shared.buffer);
        var wait = Atomics.waitAsync(before, 0, 0);
        shared.grow(1);
        var after = new Int32Array(shared.buffer);
        after[1] = 42;
        array[9] = 40;
    "#
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);

    let fresh = Wasm::default();
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &fresh,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge);
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    assert!(saved.trusted_rebind(&realm, SERVICE).is_err());
    saved.trusted_rebind(&resumed, SERVICE).unwrap();
    let (copy, _) = capture(&host);
    assert_eq!(saved.store, copy.store);
    let read = r#"
        if (glob.value !== obj || calls !== 1) throw 1;
        new W.Instance(unused);
        if (inst.exports.mem.buffer !== array.buffer) throw 2;
        if (!wait.async || before[1] !== 42 || Atomics.notify(after, 0) !== 1) throw 3;
        before[2] = 41;
        shared.grow(1);
        const newest = new Int32Array(shared.buffer);
        if (newest[1] !== 42 || newest[2] !== 41 || newest[32768] !== 0) throw 4;
        newest[3] = 43;
        if (before[3] !== 43 || after[3] !== 43) throw 5;
        array[8] = 17;
        inst.exports.mem.grow(1);
        const grown = new Uint8Array(inst.exports.mem.buffer);
        if (array.byteLength !== 0 || grown[8] !== 17 || grown[65536] !== 0) throw 6;
        inst.exports.plus()
    "#;
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(run(resumed.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(capture(&js).0.store, capture(&host).0.store);
}

/// Version mismatch, a forged catalog and inadequate resources fail before
/// callers can regrant any host service.
#[test]
fn invalid_pair() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (saved, stream) = capture(&js);
    let check = |header: &Checkpoint, records: &[Saved]| {
        run(Bridge::restore(
            &wasm,
            policy.clone(),
            limits,
            header,
            &mut Reader(records),
        ))
        .err()
    };
    let mut bad = saved.clone();
    for version in [saved.version - 1, saved.version + 1] {
        bad.version = version;
        assert_eq!(check(&bad, &stream.0), Some(SnapshotError::Version));
    }
    bad = saved.clone();
    bad.store.version += 1;
    assert_eq!(check(&bad, &stream.0), Some(SnapshotError::Version));
    let wrong = Some(SnapshotError::Identity);
    wasm.local
        .cancelled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        check(&saved, &stream.0),
        Some(SnapshotError::Runtime(Error::Cancelled))
    );
    wasm.local
        .cancelled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    bad = saved.clone();
    bad.capacity += 1;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad.bytes += 1;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad = saved.clone();
    bad.store.memory = 0;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad.store.memory = 8 * (saved.modules + saved.instances);
    assert_eq!(check(&bad, &stream.0), wrong);
    bad = saved.clone();
    bad.modules = usize::MAX / 16;
    assert_eq!(check(&bad, &stream.0), wrong);
    for record in [Saved::Count(1), Saved::Bytes(vec![0; 8])] {
        let mut records = stream.0.clone();
        records[0] = record;
        assert_eq!(check(&saved, &records), wrong);
    }
    let mut records = stream.0.clone();
    records[saved.modules] = Saved::Bytes(vec![]);
    assert_eq!(check(&saved, &records), wrong);
    records[saved.modules] = Saved::Count(saved.modules);
    assert_eq!(check(&saved, &records), wrong);
    for resource in [
        Resource::Modules,
        Resource::Fuel,
        Resource::MemoryBytes,
        Resource::VerifyWork,
    ] {
        let mut limit = policy.clone();
        limit.set(resource, Limit::Finite(0));
        assert_eq!(
            run(Bridge::restore(
                &wasm,
                limit,
                limits,
                &saved,
                &mut Reader(&stream.0)
            ))
            .err(),
            Some(SnapshotError::Runtime(Error::Limit(resource)))
        );
    }
}

/// An uninstalled service has no identity to regrant. Serialized module
/// bytes must also pass through the host codec.
#[test]
fn invalid_capture() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let check = || {
        js.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot(&mut jillclimb_wasm_host::Bounded {
                codec: Stream::default(),
                remaining: 0,
            })
            .err()
    };
    assert_eq!(check(), Some(SnapshotError::Runtime(Error::InvalidState)));
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    assert_eq!(
        check(),
        Some(SnapshotError::Runtime(Error::Host(
            willclimb::HostError::Denied
        )))
    );
}

/// Restore reapplies the receiving host's module and live size bounds,
/// including grown sizes and compiled modules with no instances.
#[test]
fn receiving_host_controls_admission() {
    use jillclimb_extension_wasm::EmbeddingLimits;
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat("(module (memory 0)(memory 0))");
    let setup = format!(
        r#"
        var unused = new WebAssembly.Module(new Uint8Array({bytes:?}));
        var mem = new WebAssembly.Memory({{initial:0}});
        var tab = new WebAssembly.Table({{initial:0,element:"externref"}});
        mem.grow(1);
        tab.grow(1);
        "#
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    let exact = EmbeddingLimits {
        memories: 2,
        memory_pages: 1,
        table_elements: 1,
        ..Default::default()
    };
    for (bounds, error) in [
        (
            EmbeddingLimits {
                memories: 1,
                ..exact
            },
            Some(Resource::Modules),
        ),
        (
            EmbeddingLimits {
                memory_pages: 0,
                ..exact
            },
            Some(Resource::MemoryBytes),
        ),
        (
            EmbeddingLimits {
                table_elements: 0,
                ..exact
            },
            Some(Resource::MemoryBytes),
        ),
        (exact, None),
    ] {
        let fresh = Wasm::with_limits(bounds);
        assert_eq!(
            run(Bridge::restore(
                &fresh,
                policy.clone(),
                limits,
                &saved,
                &mut Reader(&stream.0)
            ))
            .err(),
            error.map(|resource| SnapshotError::Runtime(Error::Limit(resource)))
        );
    }
}

/// A store restore under a more permissive host can grow past the old host's
/// live size limits. Declared Wasm maxima still apply.
#[test]
fn receiving_host_can_allow_growth() {
    use willclimb::{EmbeddingLimits, Policy, Store, Value as WasmValue, parse};
    let wasm = Wasm::with_limits(EmbeddingLimits {
        memory_pages: 0,
        ..Default::default()
    });
    let bytes = wat(r#"(module (memory (export "mem") 0 1))"#);
    let module = parse(&wasm, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&wasm, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mem = store.export(instance, "mem").unwrap();
    assert_eq!(run(store.memory_grow(mem, 1)), Ok(WasmValue::I32(-1)));
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let fresh = Wasm::default();
    let mut resumed = run(Store::restore(
        &fresh,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(WasmValue::I32(0)));
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(WasmValue::I32(-1)));
}

/// A catalog lookup costs constant work, even for the last of many
/// separately compiled modules with identical bytes.
#[test]
fn indexed_module_capture() {
    let policy = conformance_policy();
    let mut credit = policy.clone();
    credit.set(Resource::VerifyWork, Limit::Finite(512));
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (before, _) = capture(&js);
    let setup = r#"
        let bytes = new Uint8Array([0,97,115,109,1,0,0,0]), last;
        for (let i = 0; i < 64; i++) last = new WebAssembly.Module(bytes);
        for (let i = 0; i < 64; i++) new WebAssembly.Instance(last);
    "#;
    let code = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    assert_eq!(saved.modules, before.modules + 64);
    assert_eq!(saved.instances, before.instances + 64);
    for id in &stream.0[saved.modules + before.instances..saved.modules + saved.instances] {
        assert!(matches!(id, Saved::Count(i) if *i == saved.modules - 1));
    }
}

/// A native memory and its JS backing store have exactly one pairing, even
/// across restore. Rejected transfers cannot consume pending writes.
#[test]
fn memory_mirror_ownership() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = Realm::new(&js, &policy);
    let probe = jillclimb::HostBinding::Function {
        arity: 1,
        service: SERVICE,
    };
    run(realm.install(None, "probe", probe)).unwrap();
    let bytes = wat(r#"(module
        (memory (export "first") 1)
        (memory (export "second") 1)
        (func (export "write") (i32.store8 (i32.const 0) (i32.const 42))))"#);
    let setup = format!(
        r#"
        var PARSE = 1, INSTANTIATE = 12, INSTANCE = 13, EXPORT = 14, CALL = 17, BIND = 99;
        var GROW = 31, IN = 32, OUT = 33, DETACH = 34, PAGE = 65536, REJECT = -4;
        probe(BIND, probe);
        probe(INSTANTIATE, probe(PARSE, new Uint8Array({bytes:?})));
        var i = probe(INSTANCE), m = probe(EXPORT, i, 0), n = probe(EXPORT, i, 1);
        var write = probe(EXPORT, i, 2);
        var primary = new ArrayBuffer(PAGE), other = new ArrayBuffer(PAGE);
        probe(OUT, m, primary, PAGE) === 0 && probe(CALL, write) === 0
        "#
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));

    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &fresh,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge);
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    saved.trusted_rebind(&resumed, SERVICE).unwrap();

    let check = r#"
        const errors = [
          probe(OUT, m, other, PAGE) !== REJECT,
          probe(IN, m, other, PAGE) !== REJECT,
          probe(OUT, n, primary, PAGE) !== REJECT,
          probe(IN, m, primary, PAGE) !== REJECT,
          probe(OUT, m, primary, PAGE) !== 0 || new Uint8Array(primary)[0] !== 42,
          probe(OUT, n, other, PAGE) !== 0
        ];
        new Uint8Array(primary)[1] = 11;
        errors.push(probe(OUT, m, primary, PAGE) !== REJECT);
        errors.push(probe(IN, m, primary, PAGE) !== 0);
        probe(GROW, m, 0);
        errors.push(probe(IN, m, primary, PAGE) !== REJECT);
        errors.push(probe(OUT, m, primary, PAGE) !== REJECT);
        probe(DETACH, primary, m);
        const next = new ArrayBuffer(PAGE);
        errors.push(probe(OUT, m, next, PAGE) !== 0 || new Uint8Array(next)[1] !== 11);
        // Bulk replacement of the local allocation preserves ownership.
        new Uint8Array(next).set(new Uint8Array([12, 13]), 0);
        errors.push(probe(IN, m, next, PAGE) !== 0);
        errors.push(probe(OUT, m, next, PAGE) !== 0 || new Uint8Array(next)[0] !== 12);
        errors.reduce((mask, failed, bit) => mask | (failed << bit), 0)
    "#;
    let check = run(compile(&Local, check, CompileOptions::default(), &policy)).unwrap();
    let live = run(realm.execute(&check)).unwrap();
    let restored = run(resumed.execute(&check)).unwrap();
    assert_eq!((live, restored), (Value::Number(0.0), Value::Number(0.0)));
}

fn script(realm: &Realm<'_, Javascript<'_>>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &conformance_policy(),
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap()
}

fn with_imports(setup: &[&str], test: impl Fn(&Realm<'_, Javascript<'_>>)) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits).with_imports();
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    for source in setup {
        script(&realm, source);
    }
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    let host = Javascript::new(&fresh, policy.clone(), limits).with_imports();
    let bridge = run(Bridge::restore(
        &fresh,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge);
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    saved.trusted_rebind(&resumed, SERVICE).unwrap();

    test(&realm);
    test(&resumed);
}

fn check_referrer(realm: &Realm<'_, Javascript<'_>>, source: &str) {
    assert_eq!(
        realm
            .pending_module(|r| r.referrer().source() == Some(source))
            .unwrap(),
        Some(true)
    );
}

/// Indirect eval during Wasm argument coercion must use the guest caller
/// even after the private adapter and bound functions cross a checkpoint.
#[test]
fn wasm_adapter_forwards_guest_referrer() {
    with_imports(&[TABLE_IMPORT], |realm| {
        let source = "get()";
        script(realm, source);
        check_referrer(realm, source);
    });
}

/// Replacing a strict tail caller with an adapter preserves the defining
/// script, even when the older guest frame belongs to a different script.
#[test]
fn wasm_adapter_forwards_tail_referrer() {
    with_imports(&[TABLE_IMPORT], |realm| {
        let source = "'use strict'; const tail = () => get();";
        script(realm, source);
        script(realm, "tail()");
        check_referrer(realm, source);
    });
}

/// A host call has no ambient script. Private Wasm frames must not grant
/// their own loader identity to eval.
#[test]
fn wasm_adapter_cannot_supply_detached_referrer() {
    with_imports(&[TABLE_IMPORT], |realm| {
        let Value::Object(get) = script(realm, "get") else {
            panic!()
        };
        let outcome = run(realm.call(get, Value::Undefined, &[]));
        assert!(matches!(
            outcome,
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::MissingCapability(jillclimb::Capability::ModuleLoader)
            ))
        ));
    });
}

/// A bound Wasm callback in a ready Promise reaction forwards the source
/// that enqueued the job.
#[test]
fn wasm_adapter_forwards_job_referrer() {
    with_imports(&[TABLE_IMPORT], |realm| {
        let source = "Promise.resolve().then(get)";
        script(realm, source);
        assert!(run(realm.run_next_job()).unwrap());
        check_referrer(realm, source);
    });
}

/// A suspended adapter uses its job's script or the strict tail caller
/// it replaced. Serializing its activation cannot change either identity.
#[test]
fn wasm_instantiation_forwards_referrer_after_await() {
    let bytes = wat(r#"(module (import "js" "f" (func)))"#);
    let setup = format!(
        r#"const bytes = new Uint8Array({bytes:?});
           const bindings = Object.defineProperty({{}}, "js", {{
               get: eval.bind(null, "import('dep'); ({{f: Math.abs}})")
           }});"#
    );
    let direct = "WebAssembly.instantiate(bytes, bindings)";
    let tail = "'use strict'; const make = () => WebAssembly.instantiate(bytes, bindings)";
    for (before, invoke, source) in [("", direct, direct), (tail, "make()", tail)] {
        with_imports(&[&setup, before, invoke], |realm| {
            assert!(run(realm.run_next_job()).unwrap());
            check_referrer(realm, source);
        });
    }
}
