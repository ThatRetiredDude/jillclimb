//! Typed-array sorting through the public interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// The default order is numeric with negative zero first and NaNs last.
/// Copying ignores an overridden constructor and preserves the element kind.
#[test]
fn numeric_order() {
    check(
        "var a = new Float64Array([NaN, 0, 10, -0, 2, NaN, -Infinity]); \
         a.constructor = null; var b = a.toSorted(); \
         b instanceof Float64Array && a.buffer !== b.buffer && Number.isNaN(a.at(0)) && \
         b.at(0) === -Infinity && Object.is(b.at(1), -0) && Object.is(b.at(2), 0) && \
         b.at(3) === 2 && b.at(4) === 10 && Number.isNaN(b.at(5)) && Number.isNaN(b.at(6))",
    );
}

/// Wide integers compare without rounding. In-place sorting returns the
/// original view and updates exactly its byte range in the backing block.
#[test]
fn integers_and_aliases() {
    check(
        "var a = new BigInt64Array([10n, 9007199254740993n, 9007199254740992n, -1n, -2n]); \
         var b = a.subarray(1, 4); b.sort() === b && a.at(0) === 10n && \
         a.at(1) === -1n && a.at(2) === 9007199254740992n && \
         a.at(3) === 9007199254740993n && a.at(4) === -2n",
    );
    check(
        "var a = new BigUint64Array([-1n, 0n]); \
         a.sort().at(1) === 18446744073709551615n && a.at(0) === 0n",
    );
}

/// Equal comparator results are stable. Both the call and its result's
/// number conversion can run guest code without changing collected values.
#[test]
fn stable_comparisons() {
    check(
        "var a = new Int8Array([21, 12, 22, 11]), coerce = 0, calls = 0; \
         var b = a.toSorted(function(x, y) { \
           calls++; a.fill(9); return { valueOf: function() { \
             coerce++; return x % 10 === y % 10 ? NaN : (x % 10) - (y % 10); \
           }}; \
         }); \
         coerce === calls && calls > 0 && a.at(0) === 9 && \
         b.at(0) === 21 && b.at(1) === 11 && b.at(2) === 12 && b.at(3) === 22",
    );
}

/// Sorting a shrunk tracking view writes the valid prefix. Detaching
/// the source prevents further writes and leaves a sorted copy intact.
#[test]
fn bounds_after_comparison() {
    check(
        "var b = new ArrayBuffer(4, { maxByteLength: 8 }); var a = new Uint8Array(b); \
         a.set([4, 3, 2, 1]); var same = a.sort(function(x, y) { b.resize(2); return x-y; }); \
         var moved, copy = a.toSorted(function(x, y) { moved = b.transfer(); return y-x; }); \
         same === a && a.length === 0 && copy.toHex() === '0201' && \
         new Uint8Array(moved).toHex() === '0102'",
    );
    check(
        "var a = Uint8Array.fromHex('0201'), moved; \
         var r = a.sort(function(x, y) { moved = a.buffer.transfer(); return x - y; }); \
         r === a && a.length === 0 && new Uint8Array(moved).toHex() === '0201'",
    );
}

/// Invalid comparators and failed number conversions throw before
/// sorted values are published. Earlier guest mutations remain visible.
#[test]
fn abrupt_results() {
    check(
        "var a = new Int16Array([2, 1]), n = 0; \
         try { new Int16Array(0).sort(null); } catch(e) { if (e instanceof TypeError) n++; } \
         try { a.sort(function(){return 1n;}); } catch(e) { if (e instanceof TypeError) n++; } \
         try { a.sort(function(){a.fill(7,0,1); throw 42;}); } catch(e) { if (e === 42) n++; } \
         n === 3 && a.at(0) === 7 && a.sort().at(1) === 7",
    );
}

/// Suspended comparisons retain separate scratch windows on the guest
/// stack, even when sort and result coercion nest repeatedly.
#[test]
fn nested_comparisons() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "function nested(n) { \
                   var a = new Uint16Array([2,1]); \
                   a.sort(function(x,y) { return { valueOf: function() { \
                     return n > 0 ? (x-y)*nested(n-1) : x-y; \
                   }}; }); \
                   return a.at(0); \
                 } nested(32) === 1",
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Re-enabling one quota rejects scratch growth and guest callbacks
/// outside the guest's catch block.
#[test]
fn scratch_limits() {
    for (resource, limit, source) in [
        (
            Resource::MemoryBytes,
            8 * 1024 * 1024,
            "var a = new Uint8Array(500000); try { a.sort(); } catch(e) { 1; }",
        ),
        (
            Resource::Frames,
            2,
            "var a = new Uint8Array(2); try { a.toSorted((x,y)=>x-y); } catch(e) { 1; }",
        ),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        if matches!(resource, Resource::Fuel | Resource::MemoryBytes) {
            assert!(jillclimb_host::poll(realm.execute(&p)).is_pending());
            continue;
        }
        let result = run(realm.execute(&p));
        assert!(
            matches!(result, Err(ExecutionError::Fault(Fault::Exhausted(r))) if r == resource),
            "{result:?}"
        );
    }
}

/// Growth preserves the prefix outside a nonzero offset and the newly
/// created suffix. The sort only writes positions it originally read.
#[test]
fn growth_during_sort() {
    check(
        "var b = new ArrayBuffer(6, { maxByteLength: 10 }); \
         var a = new Uint16Array(b, 2), whole = new Uint16Array(b); \
         whole.set([17, 9, 3]); \
         a.sort(function(x,y) { b.resize(10); whole[4] = 12; return x-y; }); \
         whole[0] === 17 && a[0] === 3 && a[1] === 9 && a[2] === 0 && a[3] === 12",
    );
}

/// Empty and singleton input never invokes a valid comparator, and
/// a copying sort always returns a distinct view and buffer.
#[test]
fn trivial_lengths() {
    check(
        "function no(){throw 17;} \
         var a = new Int8Array(0), b = a.toSorted(no), c = new Float16Array([-0]); \
         a.sort(no) === a && b !== a && b.buffer !== a.buffer && b.length === 0 && \
         c.sort(no) === c && Object.is(c.toSorted(no)[0], -0)",
    );
}
