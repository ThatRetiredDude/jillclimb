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

/// Shared imports retain their type, and both engines see atomic writes through
/// every alias of a memory before and after growth. This agent cannot block.
#[test]
fn shared_memory() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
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
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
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
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(&format!(
        "new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({bytes:?}))).exports.check()"
    ));
    run(realm.execute(&check)).unwrap();
}
