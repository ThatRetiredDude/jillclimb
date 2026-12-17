//! Exposed memory lifetimes on a host with catchable JS resource limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb::{CompileOptions, ExtensionHost, ExtensionId, Host, HostCall, HostResult, Value};
use jillclimb_extension_wasm::Bridge;
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_wasm_host::wat;
use jillclimb_wasm_js_host::{SERVICE, Wasm};
use willclimb::Limits;

struct Limited<'a>(Mutex<Option<Bridge<'a, Wasm>>>);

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
    let policy = conformance_policy();
    let host = Limited(Mutex::new(Some(Bridge::new(
        &wasm,
        policy.clone(),
        Limits::default(),
    ))));
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(module);
    let source = format!(
        "const x = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({bytes:?}))).exports;\n{script}"
    );
    let code = run(jillclimb::compile(
        &Local,
        &source,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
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
