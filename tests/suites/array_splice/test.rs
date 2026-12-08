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
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Missing arguments and explicit undefined delete different counts.
/// Removed properties preserve holes while `toSpliced` produces own entries.
#[test]
fn argument_presence_and_holes() {
    check(
        r#"
        const a = [1];
        a.length = 4;
        a[3] = 4;
        const dense = a.toSpliced();
        const empty = a.splice();
        const insert = a.splice(-2, undefined, 9);
        const removed = a.splice(1);
        const rest = a.splice(undefined);
        dense.length === 4 && 1 in dense && dense[1] === undefined && 2 in dense
            && empty.length === 0 && insert.length === 0 && removed.length === 4
            && !(0 in removed) && removed[1] === 9 && !(2 in removed)
            && removed[3] === 4 && rest[0] === 1 && a.length === 0;
    "#,
    );
}

/// Coerce start and count before the first read. The copying method
/// ignores species and never reads the excluded indices.
#[test]
fn copy_effect_order() {
    check(
        r#"
        let order = 0;
        const a = [0, 1, 2];
        Object.defineProperty(a, 'constructor', { get: function() { throw 99; }});
        Object.defineProperty(a, '0', { get: function() {
            order = order * 10 + 3;
            return 33;
        }});
        Object.defineProperty(a, '1', { get: function() { throw 98; }});
        Object.defineProperty(a, '2', { get: function() {
            order = order * 10 + 4;
            return 44;
        }});
        const start = {valueOf: function() { order = 1; return -2.9; }};
        const count = {valueOf: function() { order = order * 10 + 2; return 1; }};
        const b = a.toSpliced(start, count, 8, 9);
        order === 1234 && b.length === 4 && b[0] === 33 && b[1] === 8
            && b[2] === 9 && b[3] === 44 && a.length === 3;
    "#,
    );
}

/// A species constructor may return the original array. Setting the
/// deleted range's length then removes indices before the tail is read.
#[test]
fn aliased_result() {
    check(
        r#"
        const a = [1, 2, 3, 4];
        a.constructor = {};
        a.constructor[Symbol.species] = function(n) {
            if (n !== 2) throw 1;
            return a;
        };
        const b = a.splice(1, 2, 9);
        a === b && a.length === 3 && a[0] === 2 && a[1] === 9 && !(2 in a);
    "#,
    );
}

/// Shrinking an array-like receiver resolves an inherited getter before
/// each destination write and respects changes made by the setter.
#[test]
fn generic_live_move() {
    check(
        r#"
        let order = 0;
        const proto = {
            get length() { order = 1; return 4; },
            set length(n) { if (n !== 3 || 3 in this) throw 1; order = order * 10 + 6; },
            get 0() { order = order * 10 + 2; return 22; },
            set 0(n) { if (n !== 33) throw 2; order = order * 10 + 4; this[2] = 7; },
            get 1() { order = order * 10 + 3; return 33; },
            set 1(n) { if (n !== 7) throw 3; order = order * 10 + 5; },
        };
        const a = Object.create(proto);
        a[3] = 8;
        const b = Array.prototype.splice.call(a, 0, 1);
        b.length === 1 && b[0] === 22 && a[2] === 8 && order === 123456;
    "#,
    );
}

/// A removed result's length setter precedes a rightward move, even
/// when the moved range and its destinations do not overlap.
#[test]
fn insertion_order() {
    check(
        r#"
        const a = [1, 2];
        let order = 0;
        a.constructor = {};
        const result = {set length(n) {
            if (n !== 0) throw 7;
            order = 1;
        }};
        a.constructor[Symbol.species] = function() {return result;};
        Object.defineProperty(a, '1', { get: function() {
            order = order*10+2; return 2;
        }, set: function(n) { if (n !== 11) throw 8; order=order*10+5; }});
        Object.defineProperty(a, '0', { get: function() {
            order=order*10+3; return 1;
        }, set: function(n) { if (n !== 10) throw 9; order=order*10+4; }});
        a.splice(0,0,10,11,12) === result && order === 12345
            && a.length === 5 && a[2] === 12 && a[3] === 1 && a[4] === 2;
    "#,
    );
}

/// Failure to delete a property keeps earlier writes. Length overflow
/// precedes indexed reads, with distinct safe-integer and array errors.
#[test]
fn abrupt_limits() {
    check(
        r#"
        let failures = 0;
        const a = [7, 8, 9];
        Object.defineProperty(a, '2', { configurable: false });
        try { a.splice(0, 1); } catch(e) { if (e instanceof TypeError) failures++; }
        const x = { length: 9007199254740991, get 0() { throw 99; } };
        try { Array.prototype.splice.call(x,0,0,1); } catch(e) { if (e instanceof TypeError) failures++; }
        try { Array.prototype.toSpliced.call(x); } catch(e) { if (e instanceof RangeError) failures++; }
        const ok = Array.prototype.toSpliced.call(x, 0, Infinity, 1);
        failures === 3 && a.length === 3 && a[0] === 8 && a[1] === 9
            && a[2] === 9 && ok.length === 1 && ok[0] === 1;
    "#,
    );
}

/// A length getter can expose a primitive wrapper. Later indexed
/// reads and its length setter must use that same object.
#[test]
fn boxed_receiver() {
    check(
        r#"
        const a = Array.prototype.toSpliced.call('abc', 1, 1, 'z');
        if (a[0] !== 'a' || a[1] !== 'z' || a[2] !== 'c') throw 1;
        let seen;
        Object.defineProperty(Number.prototype, 'length', {
            get: function() { seen = this; this[0] = 'old'; return 1; },
            set: function(n) { if (this !== seen || n !== 1) throw 2; }
        });
        const old = Array.prototype.splice.call(5, 0, 1, 'new');
        seen instanceof Number && seen[0] === 'new' && old[0] === 'old';
    "#,
    );
}
