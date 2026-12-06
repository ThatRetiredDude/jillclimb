//! Date formatters through guest calls and snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use snapshot_examples::{Encoding, Output};

fn exercise(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A derived constructor reads its prototype before the locale list and
/// options. Later coercions retain the formatter's original internal slots.
#[test]
fn constructor_getters() {
    exercise(
        r"
        var log = '';
        function Target() {}
        var C = Target.bind(null);
        var proto = Object.create(Intl.DateTimeFormat.prototype);
        Object.defineProperty(C, 'prototype', { get: function(){
            if (this !== C) throw 1;
            log += 'p';
            return proto;
        }});
        var locales = { get length(){ log += 'l'; return 1; }, 0: 'en-u-hc-h23' };
        var opts = {
            get timeZone(){
                log += 'z';
                return { toString(){log += 's';return 'US/Eastern';} };
            },
            get hour(){ log += 'h'; return 'numeric'; },
            minute: 'numeric'
        };
        var fmt = Reflect.construct(Intl.DateTimeFormat, [locales,opts], C);
        var display = fmt.format;
        var v = {};
        v[Symbol.toPrimitive] = function(hint){
            log += hint;
            Object.setPrototypeOf(fmt,null);
            return 0;
        };
        var selected = Object.getPrototypeOf(fmt) === proto &&
            fmt.resolvedOptions().timeZone === 'America/New_York';
        selected && display(v) === '19:00' && log === 'plzshnumber' &&
            Object.getPrototypeOf(fmt) === null && display(new Date(0)) === '19:00';
    ",
    );
}

/// `TimeClip` follows both conversions, but missing arguments and
/// non-numeric primitive types abort before converting the second value.
#[test]
fn range_order() {
    exercise(
        r"
        var fmt = Intl.DateTimeFormat();
        var log = '', marker = {};
        var start = {valueOf(){ log += 'a'; return NaN; }};
        var end = {valueOf(){ log += 'b'; throw marker; }};
        var missing, type, thrown, invalid;
        try {fmt.formatRange(start);} catch (err){missing = err;}
        try {fmt.formatRange(Symbol.iterator, end);} catch (err){type = err;}
        try {fmt.formatRangeToParts(start, end);} catch (err){thrown = err;}
        try {fmt.format({valueOf(){}});} catch (err){invalid = err;}
        log === 'ab' && missing instanceof TypeError && type instanceof TypeError &&
            thrown === marker && invalid instanceof RangeError &&
            fmt.formatToParts(new Date(0))[0].value === '1';
    ",
    );
}

/// A coercion yielding undefined remains a supplied option, even if
/// a different option makes the invalid setting redundant.
#[test]
fn option_order() {
    exercise(
        r"
        var log = '';
        var first,second;
        try {
            Intl.DateTimeFormat('en',{
                hour12: true,
                get hourCycle(){ log+='a';return {toString(){log+='b';}};},
                get timeZone(){throw 1;}
            });
        } catch (err) {first=err;}
        try {
            Intl.DateTimeFormat('en',{
                year:'numeric',
                get dateStyle(){ log+='c';return 'short';},
                get timeStyle(){ log+='d';return 'long';}
            });
        } catch (err) {second=err;}
        first instanceof RangeError && second instanceof TypeError && log === 'abcd';
    ",
    );
}

/// Both encodings preserve aliases, zone transitions and the guest date.
/// No cached function carries authority to obtain the current time.
#[test]
fn restore_date_and_formatter() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        r"
        var fmt = Intl.DateTimeFormat('en-u-hc-h23', {
            timeZone: 'US/Eastern', hour: 'numeric', minute: 'numeric', timeZoneName: 'longOffset'
        });
        var date = new Date(1730611800000);
        var saved = { f: fmt.format, d: date };
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        r"
        var previous = date.getTime();
        date.setTime(1730615400000);
        saved.d === date && saved.f === fmt.format &&
            saved.f(saved.d) === '01:30 GMT-05:00' &&
            fmt.formatRange(previous, date) === '01:30 GMT-04:00';
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let clock = run(compile(
        &Local,
        "try { saved.f(); } catch (err) { true; }",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for current in [&realm, &restored] {
            assert_eq!(run(current.execute(&next)).unwrap(), Value::Boolean(true));
        }
        let original = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );
        assert!(matches!(
            run(restored.execute(&clock)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// Nested format calls use guest frames. Limited instances cannot catch
/// exhaustion even when using code compiled under a permissive policy.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r"
            var format = Intl.DateTimeFormat('en',{year:'numeric'}).format;
            var count=0;
            var item={valueOf(){
                count++;
                if (count<300) format(item);
                return 0;
            }};
            var result;
            try {result=format(item);} catch (err) {count=-1;}
            result==='1970' && count===300;
        ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(200));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
