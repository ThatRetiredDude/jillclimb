#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} {e:?}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Integer update and comparison wrap to the selected element width.
/// Aliases of the same shared block interpret signed results independently.
#[test]
fn integer_aliases() {
    check(
        "var b = new SharedArrayBuffer(8); \
         var s = new BigInt64Array(b), u = new BigUint64Array(b); \
         var wide = Atomics.store(s, 0, '36893488147419103231'); \
         var low = Atomics.load(s, 0), old = Atomics.add(u, 0, 1n); \
         wide === 36893488147419103231n && low === -1n && \
         old === 18446744073709551615n && Atomics.load(s, 0) === 0n",
    );
    check(
        "var a = new Int8Array(4); \
         Atomics.store(a, 2, 511.7) === 511 && \
         Atomics.compareExchange(a, 2, 255, 7) === -1 && \
         Atomics.exchange(a, 2, 32) === 7 && Atomics.xor(a, 2, 45) === 32 && \
         Atomics.and(a, 2, 7) === 13 && Atomics.or(a, 2, 128) === 5 && \
         Atomics.sub(a, 2, 5) === -123 && Atomics.load(a, 2) === -128",
    );
}

/// An index is checked against the initial length. Comparison and
/// replacement conversions may resize the buffer before the final access.
#[test]
fn resize_during_conversion() {
    check(
        "var b = new ArrayBuffer(8, { maxByteLength: 16 }); var a = new Int32Array(b); \
         var trace = 0; \
         var result = Atomics.compareExchange(a, \
            {valueOf: function() { trace = trace * 10 + 1; return 1; }}, \
            {valueOf: function() { trace = trace * 10 + 2; b.resize(4); return 0; }}, \
            {valueOf: function() { trace = trace * 10 + 3; b.resize(8); return 10; }}); \
         var caught = false; \
         try { Atomics.load(a, {valueOf: function() { b.resize(16); return 2; }}); } \
         catch(e) { caught = e instanceof RangeError; } \
         trace === 123 && result === 0 && Atomics.load(a, 1) === 10 && caught",
    );
}

/// Immediate asynchronous waits expose ordinary results and synchronous
/// waits cannot block this agent even when a timeout is zero.
#[test]
fn nonblocking_agent() {
    check(
        "var a = new Int32Array(new SharedArrayBuffer(4)); \
         var m = Atomics.waitAsync(a, 0, 1), t = Atomics.waitAsync(a, 0, 0, 0); \
         var caught = false; \
         try { Atomics.wait(a, 0, 0, 0); } catch(e) { caught = e instanceof TypeError; } \
         !m.async && m.value === 'not-equal' && !t.async && t.value === 'timed-out' && \
         caught && Atomics.notify(a, 0) === 0 && Atomics.isLockFree(4) && \
         Atomics.pause() === undefined",
    );
}
