//! Duration comparison through the public compiler and running realm.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use temporal_test::check;

/// Fixed times compare exactly. Calendar and zoned comparisons use
/// the relative date, including its leap day and clock transitions.
#[test]
fn units() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        for script in [
            "const cmp = Temporal.Duration.compare; cmp('P1D','PT24H') === 0",
            "cmp({nanoseconds:1}, 'PT0S') === 1 && cmp('-PT0.000000001S','PT0S') === -1",
            "cmp({seconds:9007199254740991,nanoseconds:1},{seconds:9007199254740991}) === 1",
            "cmp({months:1}, 'P29D', {relativeTo:new Temporal.PlainDateTime(2024,1,31,23)}) === 0",
            "cmp('P1D','PT24H',{relativeTo:'2024-03-10[America/New_York]'}) === -1",
            "cmp('P1D','PT24H',{relativeTo:{year:2024,month:11,day:3,timeZone:'America/New_York'}}) === 1",
            "cmp('P1M','P1M') === 0 && cmp('P1Y','P12M',{relativeTo:'2020-09-11[u-ca=coptic]'}) === 1",
        ] {
            check(&realm, script);
        }
    }
}

/// Plain comparisons add days as elapsed time after calendar units.
/// A zoned comparison with date units requires representable instants.
#[test]
fn comparison_bounds() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const cmp = Temporal.Duration.compare;
        const z = new Temporal.ZonedDateTime(8640000000000000000000n,'UTC');
        const p = z.toPlainDate();
        let rejected = false;
        try { cmp('P1D', '-P1M', { relativeTo: z }); }
        catch(e) { rejected = e instanceof RangeError; }
        rejected && cmp('P1D', '-P1M', { relativeTo: p }) === 1 &&
        cmp('P200000001D', '-P1M', { relativeTo: p }) === 1
        ",
    );
}

/// The first duration is captured before reading the second. Each
/// nested invocation has private scratch registers.
#[test]
fn reentry() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        const cmp = Temporal.Duration.compare;
        let log = '';
        const a = {get days() {
            log += 'a'; return {valueOf(){log += 'b'; return 1;}};
        }};
        const b = {get hours() {
            log += 'c';
            Object.defineProperty(a,'days',{value: 500});
            return cmp('PT2H','PT1H') + 22;
        }};
        const opts = {get relativeTo() {
            log += 'd';
            return {year:2024, month:3, day:10,
                get timeZone(){log += 'e'; return 'America/New_York';}};
        }};
        cmp(a,b,opts) === 0 && log === 'abcde';
    ",
    );
}

/// Branded arguments bypass getters. Even identical calendar durations
/// validate options and relativeTo before taking the equality shortcut.
#[test]
fn identical() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        const cmp = Temporal.Duration.compare;
        const d = new Temporal.Duration(0,1), stop = {};
        Object.defineProperty(d,'months',{get(){throw 1;}});
        let a,b,c,e;
        try {cmp(d,d,5);} catch (err) {a = err instanceof TypeError;}
        try {cmp(d,d,{get relativeTo(){throw stop;}});} catch (err) {b = err === stop;}
        try {cmp(d,d,{relativeTo:'bad'});} catch (err) {c = err instanceof RangeError;}
        try {cmp(d,'P30D');} catch (err) {e = err instanceof RangeError;}
        a && b && c && e && cmp(d,'P1M') === 0;
    ",
    );
}

/// Conversion errors prevent later fields and options from being read.
#[test]
fn abrupt() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        const cmp = Temporal.Duration.compare;
        let log = '', one, two;
        const x = {get days(){log+='a';return {valueOf(){log+='b';throw 42;}};}};
        const y = {get hours(){log+='c';return 1.25;},get years(){log+='d';}};
        const z = {get relativeTo(){log+='e';}};
        try {cmp(x,y,z);} catch (err) {one = err === 42;}
        try {cmp('PT0S',y,z);} catch (err) {two = err instanceof RangeError;}
        one && two && log === 'abc';
    ",
    );
}

/// Repeatedly suspending a comparison in its second operand keeps the
/// native stack bounded. Frame exhaustion escapes a guest catch block.
#[test]
fn nested_comparisons() {
    assert!(align_of::<temporal_compare::Resume>() <= 8);
    assert!(size_of::<temporal_compare::Resume>() <= 136);
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r"
                function compare(n) {
                    if (n === 0) return 0;
                    return Temporal.Duration.compare({days: n},
                        {get days(){return n + compare(n-1);}});
                }
                try {compare(128);} catch(e) {99;}";
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(0.));
            policy.set(Resource::Frames, Limit::Finite(64));
            let restricted = Realm::new(&Local, &policy);
            assert!(matches!(
                run(restricted.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
