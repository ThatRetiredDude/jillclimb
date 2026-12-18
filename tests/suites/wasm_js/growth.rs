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
        include_str!("growth_cases/check.js.in"),
        bytes = bytes,
        script = script
    );
    assert_eq!(host.execute(&source), Value::Boolean(true));
}

/// A zero-page grow must detach the previous buffer before control returns
/// to JS. A later no-op call must never finish an interrupted detachment.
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
    host.0
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .snapshot(&mut Stream::default())
        .unwrap();
}
