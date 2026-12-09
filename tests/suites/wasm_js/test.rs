//! Opt-in, quota and reentry invariants across both interpreters.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_interpreter::{CompileOptions, Program, Realm, Value, compile};
use jillclimb_wasm_host::wat;
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb_interpreter::{Limit, Limits, Resource};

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

/// A plain JS realm knows nothing about Wasm. One explicit grant installs
/// only the public API and a second realm cannot claim that store.
#[test]
fn explicit_grant() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let plain = Realm::new(&host, &policy);
    let enabled = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(r#"!("__willclimb" in globalThis) && "WebAssembly" in globalThis"#);
    assert_eq!(run(plain.execute(&check)).unwrap(), Value::Boolean(false));
    assert_eq!(run(enabled.execute(&check)).unwrap(), Value::Boolean(true));
    assert!(run(extension_wasm::realm(&host, &policy, SERVICE)).is_err());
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
    let realm = fund(&wasm, extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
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

/// The JS profile counts repeated locals plus parameters, enforces runtime
/// growth limits inside guest code and accepts multiple memories.
#[test]
fn embedding_limits() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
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
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(&format!(
        "const bytes = new Uint8Array({:?});\n{}",
        wat(ROUNDTRIP),
        include_str!("poison.js")
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}
