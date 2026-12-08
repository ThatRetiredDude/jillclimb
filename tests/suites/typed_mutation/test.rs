//! Typed array mutations through the public compiler and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let script = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// The target brand precedes offset coercion. A negative offset fails
/// before detached bounds, but +Infinity must observe source length.
#[test]
fn set_validation_order() {
    check(
        "let b = new ArrayBuffer(2), a = new Uint8Array(b), order = '';
        let src = { get length() {
            order += 'l';
            return {valueOf(){order += 'v'; throw 13}};
        }};
        let off = {valueOf(){order += 'o'; return -1}};
        try { a.set.call({}, src, off) } catch (e) {if (e instanceof TypeError) order += 't'}
        try { a.set(src, Infinity) } catch (e) {if (e === 13) order += 'e'}
        b.transfer();
        try { a.set(src, off) } catch (e) {if (e instanceof RangeError) order += 'r'}
        try { a.set(src) } catch (e) {if (e instanceof TypeError) order += 'd'}
        order === 'tlveord'",
    );
}

/// Each element is visible to the next getter. An abrupt conversion
/// preserves the written prefix and suppresses subsequent reads.
#[test]
fn set_interleaves_reads_and_writes() {
    check(
        "let a = new BigUint64Array(3), order = '';
        let src = {
            get length() {order += 'l'; return 3},
            get 0() {order += 'a'; return {valueOf(){order += 'v'; return -1n}}},
            get 1() {if (a[0] === 18446744073709551615n) order += 'b';
                     a[2] = 9n; return {valueOf(){throw src}}},
            get 2() {order += 'c'}
        };
        try {a.set(src)} catch(e) {if (e === src) order += 'x'}
        order === 'lavbx' && a[1] === 0n && a[2] === 9n",
    );
}

/// A primitive source is boxed once. Inherited getters observe the
/// same wrapper and each other's mutations.
#[test]
fn set_primitive_receiver() {
    check(
        "let a = new Uint8Array(2), seen;
        Object.defineProperty(Number.prototype, 'length', {get:function() {
            'use strict'; seen = this; this[0] = 7; return 2;
        }});
        Object.defineProperty(Number.prototype, '1', {get:function() {
            'use strict'; return seen === this ? this[0] + 1 : 0;
        }});
        a.set(42) === undefined && seen.valueOf() === 42 && a[0] === 7 && a[1] === 8",
    );
}

/// Set captures length after offset conversion, then converts each value
/// even if a length getter shrinks the view or a prior write detached it.
#[test]
fn set_live_extent() {
    check(
        "let b = new ArrayBuffer(1, {maxByteLength: 4}), a = new Uint8Array(b), order = '';
        let src = {
            get length(){b.resize(0); return 2},
            0: {valueOf(){order += 'a'; b.resize(3); return 5}},
            get 1(){order += a[1]; b.transfer(); return {valueOf(){order += 'b'; return 6}}}
        };
        a.set(src, {valueOf(){b.resize(3); return 1}}) === undefined &&
        order === 'a5b' && a.length === 0",
    );
}

/// Typed sources ignore shadowed lengths and preserve overlapping raw
/// bytes. Bounds failures precede Number/BigInt incompatibility.
#[test]
fn set_overlapping_views() {
    check(
        "let b = new ArrayBuffer(12), words = new Uint32Array(b);
        let a = new Float32Array(b), src = new Float32Array(b, 0, 2);
        Object.defineProperty(src, 'length', {get:function(){throw 1}});
        words[0] = 0x7f800001; words[1] = 0xffc00042;
        a.set(src, {valueOf(){return 1}});
        let type = false, range = false;
        try {a.set(new BigInt64Array(0))} catch(e){type = e instanceof TypeError}
        try {a.set(new BigInt64Array(4))} catch(e){range = e instanceof RangeError}
        type && range && words[1] === 0x7f800001 && words[2] === 0xffc00042",
    );
}

/// Fill clamps negative indices against the original size and clips the
/// range to a smaller current length after all conversions.
#[test]
fn fill_original_indices() {
    check(
        "let b = new ArrayBuffer(5, {maxByteLength: 8}), a = new Uint8Array(b), order = '';
        function arg(k,n,size){return {valueOf(){order += k; b.resize(size); return n}}}
        let result = a.fill(arg('v',9,8),arg('s',-3,4),arg('e',5,3));
        result === a && a[1] === 0 && a[2] === 9 && order === 'vse'",
    );
}

/// Fill rechecks even an empty range, while copyWithin only rechecks
/// when the original count was positive.
#[test]
fn empty_ranges_differ() {
    check(
        "function invalidated(fill, end) {
            let b = new ArrayBuffer(2), a = new Uint8Array(b);
            let last = { valueOf(){ b.transfer(); return end } };
            try {if (fill) a.fill(0,0,last); else a.copyWithin(0,0,last)}
            catch(e) {return e instanceof TypeError}
            return false;
        }
        invalidated(true,0) && !invalidated(false,0) && invalidated(false,1)",
    );
}

/// Shrinking during copyWithin still copies the longest applicable
/// overlapping prefix in the original index space.
#[test]
fn copy_within_resize() {
    check(
        "let b = new ArrayBuffer(5, {maxByteLength: 8}), a = new Uint8Array(b), order = '';
        a.set([2,4,6,8,10]);
        function arg(k,n,size){return {valueOf(){order += k; b.resize(size); return n}}}
        let r = a.copyWithin(arg('t',-4,6),arg('s',0,6),arg('e',5,3));
        r === a && a[1] === 2 && a[2] === 4 && order === 'tse'",
    );
}

/// Deeply nested guest getter calls use explicit resumptions under
/// both quota presets on a small native stack.
#[test]
fn nested_sets() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "let a = new Uint8Array(1), n = 120;
            let src = {length:1, get 0(){ if (--n > 0) a.set(src); return a[0]+1 }};
            a.set(src); a[0] === 120",
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A proxy wrapping a typed array uses its public length and indexed
/// Get traps, without a presence check or iterator lookup.
#[test]
fn set_proxy_source() {
    check(
        "let a = new Uint8Array(2), log = '';
         let source = new Proxy(new Uint8Array(0), {
             get(target, key, receiver) {
                 if (receiver !== source) throw 17;
                 log += key;
                 if (key === 'length') return 2;
                 return a[0]+1;
             },
             has(){throw 18}
         });
         a.set(source); log === 'length01' && a[0] === 1 && a[1] === 2",
    );
}
