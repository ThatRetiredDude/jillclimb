//! Restore live `RegExp` string iterators and realm-local legacy match history.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// A custom matcher, getter and closure share aliases across restore.
/// The saved iterator retains its modes even after the flags change.
#[test]
fn custom_matcher() {
    let source = String::from(
        r#"
        (function() {
            let calls = 0, reads = 0, index = 0;
            const hit = {
                get 0() {
                    reads++;
                    return calls === 1 ? "first" : "";
                }
            };
            function make(rx, flags) {
                if (rx !== src || flags !== "vg") throw 1;
                return src;
            }
            const src = {
                constructor: { [Symbol.species]: make },
                flags: "vg",
                exec(s) {
                    if (s !== "🐛" || this !== src) throw 2;
                    calls++;
                    return calls > 2 ? null : hit;
                },
                get lastIndex() { return index; },
                set lastIndex(value) { index = value; }
            };
            const it = RegExp.prototype[Symbol.matchAll].call(src, "🐛");
            const alias = it;
            const first = alias.next().value;
            src.flags = "";
            return function() {
                if (alias !== it || first !== hit) throw 3;
                const second = it.next();
                if (!second.done && second.value !== first) throw 4;
                return 1000 * calls + 100 * reads + 10 * index + (second.done ? 1 : 0);
            };
        })()
    "#,
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            let Value::Object(step) = run(original.execute(&program)).unwrap() else {
                panic!()
            };
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            let spent = checkpoint.budget().used(Resource::Fuel);
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(spent));
            let denied = run(Realm::restore(
                &Local,
                &limited,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.call(step, Value::Undefined, &[])),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            let resumed = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            for realm in [&original, &resumed] {
                for expected in [2220.0, 3221.0, 3221.0] {
                    assert_eq!(
                        run(realm.call(step, Value::Undefined, &[])).unwrap(),
                        Value::Number(expected)
                    );
                }
            }
            let mut before = Output::new(encoding);
            let left = original.snapshot(&mut before).unwrap();
            let mut after = Output::new(encoding);
            let right = resumed.snapshot(&mut after).unwrap();
            assert_eq!(before.bytes(), after.bytes());
            for &resource in Resource::ALL {
                assert_eq!(left.budget().used(resource), right.budget().used(resource));
            }
        }
    }
}

/// Both codecs preserve the original subject, a replaced input, invalidated
/// statics, a retained getter and the legacy bit on a derived instance.
#[test]
fn legacy_match_history() {
    let source = String::from(
        r#"
        (function() {
            const C = RegExp;
            const get = Object.getOwnPropertyDescriptor(C, "$1").get;
            class Derived extends RegExp {}
            const derived = new Derived("(.)");
            const it = "A!B".matchAll(/(A|B)/g);
            const re = /(?<=(X))(🐛)(?=(!))/ug;
            if (!re.test("X🐛!Z")) throw 1;
            C.input = "\uD834";
            delete C.$1;
            let phase = 0;
            return function() {
                if (phase === 0) {
                    if (get.call(C) !== "X" || C.$2 !== "🐛" || C.$3 !== "!" ||
                        C.lastMatch !== "🐛" || C.lastParen !== "!" || re.lastIndex !== 3 ||
                        C.leftContext !== "X" || C.rightContext !== "!Z" || C.$_ !== "\uD834") throw 2;
                    if (it.next().value[1] !== "A" || get.call(C) !== "A") throw 3;
                    if (!derived.test("z")) throw 4;
                    C.$_ = true;
                    phase = 1;
                    return true;
                }
                if (phase === 1) {
                    let caught = false;
                    try { get.call(C); } catch(e) { caught = e instanceof TypeError; }
                    if (!caught || C.input !== "true") throw 5;
                    if (it.next().value[1] !== "B" || !it.next().done || get.call(C) !== "B") throw 6;
                    if (!/(23)/.test(1234)) throw 7;
                    phase = 2;
                    return true;
                }
                return get.call(C) === "23" && C.$_ === "1234" && C.lastParen === "23" &&
                    C.leftContext === "1" && C.rightContext === "4";
            };
        })()
        "#,
    );
    restore_before_each_call(source);
}

/// A failed native exec leaves history untouched. A successful exec followed
/// by failed empty-match advancement saves history. Neither finishes the iterator.
#[test]
fn failed_writes_to_species_matchers() {
    restore_before_each_call(String::from(
        r#"
        (function() {
            const input = "a🐛";
            function iterator(matcher, start) {
                const source = {
                    flags: "gu", lastIndex: start,
                    constructor: { [Symbol.species]: function() { return matcher; } }
                };
                const it = RegExp.prototype[Symbol.matchAll].call(source, input);
                Object.defineProperty(matcher, "lastIndex", { writable: false });
                return it;
            }
            function rejects(it) {
                try { it.next(); } catch (e) { return e instanceof TypeError; }
                return false;
            }
            const sticky = /(a)/y;
            const plain = /(?=(a))/;
            const tracking = iterator(sticky, 0);
            const advancing = iterator(plain, 1);
            const hit = { 0: "retry" };
            let phase = 0;
            return function() {
                if (phase === 0) {
                    if (!/(old)/.test("old") || !rejects(tracking) || RegExp.$1 !== "old") return false;
                    phase = 1;
                    return rejects(advancing) && RegExp.$1 === "a" && RegExp.lastMatch === "" &&
                        RegExp.input === input && plain.lastIndex === 1 && sticky.lastIndex === 0;
                }
                if (phase === 1) {
                    if (RegExp.$1 !== "a" || !rejects(tracking) || !rejects(advancing)) return false;
                    sticky.exec = plain.exec = function(s) {
                        if (s !== input || (this !== sticky && this !== plain)) throw 1;
                        return hit;
                    };
                    phase = 2;
                    return tracking.next().value === hit && advancing.next().value === hit;
                }
                plain.exec = () => null;
                if (!advancing.next().done || tracking.next().value !== hit) return false;
                plain.exec = () => { throw 2; };
                return advancing.next().done && plain.lastIndex === 1 && sticky.lastIndex === 0;
            };
        })()
        "#,
    ));
}

fn restore_before_each_call(source: String) {
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            let Value::Object(step) = run(original.execute(&program)).unwrap() else {
                panic!("expected step closure")
            };
            for _ in 0..3 {
                let mut saved = Output::new(encoding);
                let checkpoint = original.snapshot(&mut saved).unwrap();
                let resumed = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut saved.input(),
                ))
                .unwrap();
                for realm in [&original, &resumed] {
                    assert_eq!(
                        run(realm.call(step, Value::Undefined, &[])).unwrap(),
                        Value::Boolean(true)
                    );
                }
                let mut before = Output::new(encoding);
                let left = original.snapshot(&mut before).unwrap();
                let mut after = Output::new(encoding);
                let right = resumed.snapshot(&mut after).unwrap();
                assert_eq!(before.bytes(), after.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(left.budget().used(resource), right.budget().used(resource));
                }
            }
        }
    }
}
