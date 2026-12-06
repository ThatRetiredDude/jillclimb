#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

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

/// Skip holes without losing their indices or trailing length, and let
/// an array opt out of spreading. Primitive arguments never spread.
#[test]
fn sparse_and_primitive_items() {
    check(
        r#"
        const a = [1];
        a.length = 3;
        const b = [7, 8];
        b[Symbol.isConcatSpreadable] = false;
        const t = a.concat(b, 'xy', null, new Array(2));
        t !== a && t.length === 8 && t[0] === 1 && !(1 in t) && !(2 in t)
            && t[3] === b && t[4] === 'xy' && t[5] === null && !(7 in t);
    "#,
    );
}

/// A generic spreadable receiver resolves its inherited flag, length,
/// numeric coercion, and index getters in order before the next item.
#[test]
fn generic_effect_order() {
    check(
        r#"
        let order = 0;
        const p = {get 0() {
            order = order * 10 + 4;
            this[1] = 5;
            return 4;
        }};
        const a = Object.create(p);
        Object.defineProperty(p, Symbol.isConcatSpreadable, {get: function() {
            if (this !== a) throw 1;
            order = 1;
            return 'yes';
        }});
        Object.defineProperty(a, 'length', {get: function() {
            order = order * 10 + 2;
            return {valueOf: function() {
                order = order * 10 + 3;
                return 2.8;
            }};
        }});
        const last = {get length() { throw 99; }};
        Object.defineProperty(last, Symbol.isConcatSpreadable, {get: function() {
            order = order * 10 + 5;
            return 0;
        }});
        const t = Array.prototype.concat.call(a, last);
        order === 12345 && t.length === 3 && t[0] === 4 && t[1] === 5 && t[2] === last;
    "#,
    );
}

/// A species target receives data properties without running indexed
/// setters. Its final length setter sees all copied values.
#[test]
fn species_target() {
    check(
        r#"
        let order = 0;
        const target = {set 0(x) { throw 99; }, set length(x) {
            if (x !== 3 || this[0] !== 8 || this[1] !== 9) throw 98;
            order = order * 10 + 3;
        }};
        const src = [8];
        src.constructor = {};
        src.constructor[Symbol.species] = function(n) {
            if (n !== 0) throw 97;
            order = 1;
            return target;
        };
        Object.defineProperty(src, Symbol.isConcatSpreadable, {get: function() {
            order = order * 10 + 2;
            return undefined;
        }});
        src.concat(9, new Array(1)) === target && order === 123 && !(2 in target);
    "#,
    );
}

/// Overflow is a `TypeError` before the first indexed read. Getter
/// exceptions retain their identity across the native frame.
#[test]
fn abrupt_items() {
    check(
        r#"
        const mark = {};
        let overflow = false, failed = false;
        const x = { length: 9007199254740991, get 0() { throw mark; }};
        x[Symbol.isConcatSpreadable] = true;
        try { [1].concat(x); } catch (e) { overflow = e instanceof TypeError; }
        x.length = 1;
        try { [1].concat(x); } catch (e) { failed = e === mark; }
        overflow && failed && [1].concat(2)[1] === 2;
    "#,
    );
}

/// Primitive receivers become objects, and an inherited getter observes
/// the same wrapper that is later appended or spread.
#[test]
fn boxed_receiver() {
    check(
        r#"
        const c = Array.prototype.concat;
        const first = c.call('xy', 'z');
        if (!(first[0] instanceof String) || first[0].valueOf() !== 'xy'
            || first[1] !== 'z') throw 1;
        let seen;
        Object.defineProperty(String.prototype, Symbol.isConcatSpreadable, {
            get: function() { seen = this; return this.length > 1; }
        });
        const second = c.call('x');
        if (second[0] !== seen || typeof seen !== 'object') throw 2;
        const last = c.call('yz');
        last.length === 2 && last[0] === 'y' && last[1] === 'z';
    "#,
    );
}
