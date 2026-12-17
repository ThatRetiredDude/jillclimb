//! Wasm bridge recovery after catchable JavaScript call and buffer limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb::{CompileOptions, ExtensionHost, ExtensionId, Host, HostCall, HostResult, Value};
use jillclimb_extension_wasm::Bridge;
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_wasm_host::{Stream, wat};
use jillclimb_wasm_js_host::{SERVICE, Wasm};
use willclimb::Limits;

struct Limited<'a>(Mutex<Option<Bridge<'a, Wasm>>>);

impl<'a> Limited<'a> {
    fn new(wasm: &'a Wasm) -> Self {
        Self(Mutex::new(Some(Bridge::new(
            wasm,
            conformance_policy(),
            Limits::default(),
        ))))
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
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service, SERVICE);
        let mut bridge = self.0.lock().unwrap().take().unwrap();
        let result = bridge.dispatch(call).await.unwrap();
        *self.0.lock().unwrap() = Some(bridge);
        Ok(Some(result))
    }
}

fn check(module: &str, script: &str) {
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    let bytes = wat(module);
    let source = format!(
        "const x = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({bytes:?}))).exports;\n{script}"
    );
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

/// A zero-page grow must detach the previous buffer before control returns
/// to JS. A later no-op call must never finish an interrupted detachment.
#[test]
fn call_limit() {
    check(
        r#"(module (memory (export "mem") 1)
            (func (export "grow") (result i32) i32.const 0 memory.grow)
            (func (export "noop")))"#,
        r#"
        function probe(n, direct) {
            if (n) return 1 + probe(n - 1, direct);
            return direct ? x.mem.grow(0) : x.grow();
        }
        function test(direct) {
            let failures = 0, successes = 0;
            for (let n = 0; n < 36; n++) {
                const old = x.mem.buffer;
                try {
                    probe(n, direct);
                    if (!old.detached) return false;
                    successes++;
                }
                catch (e) { if (!(e instanceof RangeError)) throw e; failures++; }
                const detached = old.detached;
                x.noop();
                if (detached !== old.detached) return false;
            }
            return failures > 0 && successes > 0;
        }
        test(true) && test(false)
        "#,
    );
}

/// Wasm storage can grow beyond the largest JS buffer. Neither failed
/// materialization nor a second growth may leave any old buffer attached.
#[test]
fn buffer_limit() {
    check(
        r#"(module (memory $a (export "a") 1 2) (memory $b (export "b") 1 2)
            (func (export "grow")
                i32.const 1 memory.grow $a drop
                i32.const 0 memory.grow $b drop)
            (func (export "size") (result i32) memory.size $a))"#,
        r#"
        const a = x.a.buffer, b = x.b.buffer;
        try { x.grow(); } catch (e) { if (!(e instanceof RangeError)) throw e; }
        let rejected = false;
        try { x.a.buffer; } catch (e) { rejected = e instanceof RangeError; }
        a.detached && b.detached && rejected && x.size() === 2 && x.b.buffer !== b
        "#,
    );
}

/// A direct grow cannot keep the old view live if its replacement is too large.
#[test]
fn direct_buffer_limit() {
    check(
        r#"(module (memory (export "mem") 1 2)
            (func (export "size") (result i32) memory.size))"#,
        r#"
        const old = x.mem.buffer;
        const previous = x.mem.grow(1);
        old.detached && previous === 1 && x.size() === 2
        "#,
    );
}

/// An oversized shared growth must not block detachment of another memory.
/// The existing shared prefix stays live in both directions.
#[test]
fn shared_buffer_limit() {
    check(
        r#"(module (memory $s (export "s") 1 2 shared) (memory $b (export "b") 1)
            (func (export "grow")
                i32.const 1 memory.grow $s drop
                i32.const 0 memory.grow $b drop
                i32.const 0 i32.const 42 i32.store8 $s)
            (func (export "read") (result i32) i32.const 0 i32.load8_u $s)
            (func (export "notify") (result i32)
                i32.const 65536 i32.const 1 memory.atomic.notify $s))"#,
        r#"
        const prefix = new Uint8Array(x.s.buffer), old = x.b.buffer;
        try { x.grow(); } catch (e) { if (!(e instanceof RangeError)) throw e; }
        const detached = old.detached, byte = prefix[0];
        prefix[0] = 7;
        detached && byte === 42 && x.read() === 7 && x.notify() === 0
        "#,
    );
}

/// If the language call limit interrupts creation, the next read must not
/// reuse a wrapper without the native identity needed for the reverse trip.
#[test]
fn interrupted_wrapper() {
    check(
        r#"(module
            (type $item (struct))
            (table (export "items") 1 (ref null $item))
            (func $init i32.const 0 struct.new $item table.set)
            (start $init))"#,
        r"
        const {items} = x;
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
    let source = format!(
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
    );
    let wasm = Wasm::default();
    let host = Limited::new(&wasm);
    assert_eq!(host.execute(&source), Value::Number(42.0));
    host.0
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .snapshot(&mut Stream::default())
        .unwrap();
}
