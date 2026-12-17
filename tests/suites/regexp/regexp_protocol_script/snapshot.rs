//! Restore live `RegExp` string iterators and realm-local legacy match history.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use jillclimb::{
    CompileOptions, ExtensionHost, FuelPump, FuelState, Host, Limit, Policy, PumpError, Realm,
    Request, Resource, Value, compile,
};
use jillclimb_host::{Local, RealmSlot, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Metered {
    pump: FuelPump<RealmSlot<FuelState>>,
    checks: AtomicUsize,
}

impl Host for Metered {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Ordering::Relaxed);
        false
    }

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }
}

impl ExtensionHost for Metered {}

jillclimb_host::implement_storage!(Metered);

/// A failed clone must not let the next allocation reuse the exception's
/// identity. The caught diagnostic stays live across calls and checkpoints.
#[test]
fn failed_match_all_clone() {
    restore_before_each_call(String::from(
        r#"
        (function() {
            const rx = /\1/;
            Object.defineProperty(rx, "flags", { value: "u" });
            rx.lastIndex = 5;
            let saved;
            return function() {
                try { rx[Symbol.matchAll](""); } catch (e) {
                    const other = {};
                    e.marker = 1;
                    if (other === e || other.marker !== undefined || rx.lastIndex !== 5 ||
                        Object.getPrototypeOf(e) !== SyntaxError.prototype ||
                        e.message !== "invalid backreference") return false;
                    if (saved && (saved === e || saved.marker !== 1 || saved.message !== e.message))
                        return false;
                    saved = e;
                    return true;
                }
                return false;
            };
        })()
        "#,
    ));
}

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
            assert!(poll(denied.call(step, Value::Undefined, &[])).is_pending());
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

/// Both intrinsic exec and string replacement park inside a backtracking search.
/// Minimum grants reproduce the uninterrupted result, side effects and fuel cost.
#[test]
fn backtracking_resumes_with_exact_fuel() {
    for expr in ["rx.test(s)", "s.replace(rx, 'ok') === 'ok'"] {
        let host = Metered::default();
        let mut policy = Policy::permissive();
        let setup = run(compile(
            &host,
            "var rx = /^(a+)+$|a+b/, s = 'aaaaaaaab', runs = 0;",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let code = run(compile(
            &host,
            &format!("++runs; ({expr}) && runs === 1"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        let mut expected = Output::new(Encoding::Fixed);
        let complete = realm.snapshot(&mut expected).unwrap();
        policy.set(
            Resource::Fuel,
            Limit::Finite(saved.budget().used(Resource::Fuel)),
        );
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let mut task = pin!(restored.execute(&code));
        let mut consecutive = 0;
        let mut longest = 0;
        loop {
            if let Poll::Ready(result) = poll(task.as_mut()) {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            assert_eq!(request.resource, Resource::Fuel);
            if request.minimum.get() == 1 {
                consecutive += 1;
                longest = longest.max(consecutive);
            } else {
                consecutive = 0;
            }
            ticket.grant(request.minimum).unwrap();
        }
        // Charging the entire search on return would not produce these pauses.
        assert!(longest > 100, "{expr}");
        let mut actual = Output::new(Encoding::Fixed);
        let resumed = restored.snapshot(&mut actual).unwrap();
        assert_eq!(actual.bytes(), expected.bytes());
        assert_eq!(
            resumed.budget().used(Resource::Fuel),
            complete.budget().used(Resource::Fuel)
        );
    }
}

/// Both construction and intrinsic exec must park during named-capture
/// validation. Resuming must neither repeat guest effects nor add fuel.
#[test]
fn nested_named_alternatives_resume() {
    let captures = 128;
    let pattern = format!(
        "{}(?<x>a){}",
        "(?<x>a)|(?:".repeat(captures - 1),
        ")".repeat(captures - 1)
    );
    let host = Metered::default();
    let mut policy = Policy::default();
    let reference = Realm::new(&host, &policy);
    policy.set(Resource::Fuel, Limit::Finite(0));
    let limited = Realm::new(&host, &policy);
    let mut runs = [(0, 0); 2];
    for ((peak, pauses), source) in runs.iter_mut().zip([
        format!("var runs = 0, rx = new RegExp((++runs, '{pattern}')); runs === 1"),
        String::from("rx.test((++runs, 'a')) && runs === 2"),
    ]) {
        let code = run(compile(&host, &source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(reference.execute(&code)).unwrap(), Value::Boolean(true));
        let mut task = pin!(limited.execute(&code));
        loop {
            // Cancellation checks measure work already done in this poll,
            // not the size of a prepayment requested for the next one.
            host.checks.store(0, Ordering::Relaxed);
            let result = poll(task.as_mut());
            *peak = (*peak).max(host.checks.load(Ordering::Relaxed));
            if let Poll::Ready(result) = result {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            assert_eq!(request.resource, Resource::Fuel);
            *pauses += 1;
            ticket.grant(request.minimum).unwrap();
        }
        assert_eq!(
            limited.used(Resource::Fuel).unwrap(),
            reference.used(Resource::Fuel).unwrap()
        );
    }
    // Allow linear scans and realm setup, but not all pairs of captures
    // and their enclosing branches in one poll. Require enough pauses to
    // rule out just initializing the matcher's one frame per capture.
    assert!(
        runs.into_iter()
            .all(|(peak, pauses)| peak < 32 * pattern.len() && pauses >= 2 * captures),
        "{runs:?}"
    );
}
