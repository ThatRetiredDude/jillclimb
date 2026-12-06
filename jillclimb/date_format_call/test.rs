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
            fmt.resolvedOptions().timeZone === 'US/Eastern';
        selected && display(v) === '19:00' && log === 'plzshnumber' &&
            Object.getPrototypeOf(fmt) === null && display(new Date(0)) === '19:00';
    ",
    );
}

/// A revoked proxy can supply an object prototype. If its trap throws or
/// realm fallback fails, neither the locales nor the options are observed.
#[test]
fn intercepted_constructor() {
    exercise(
        r"
        var trace = '', custom = Object.create(Intl.DateTimeFormat.prototype);
        var locales = {get length(){trace+='l'; return 0;}};
        var options = {get year(){trace+='y'; return 'numeric';}};
        function target() {}
        function make(result, revoke) {
            var pair = Proxy.revocable(target, {
                get(t, key, receiver) {
                    if (t !== target || key !== 'prototype' || receiver !== pair.proxy) throw 1;
                    trace += 'p';
                    if (revoke) pair.revoke();
                    if (result === options) throw options;
                    return result;
                }
            });
            return Reflect.construct(Intl.DateTimeFormat, [locales, options], pair.proxy);
        }
        Reflect.get = function(){throw 2;};
        var first = make(custom,true), second = make(17,false), rejected, thrown;
        try {make(17,true);} catch (err) {rejected = err;}
        try {make(options,true);} catch (err) {thrown = err;}
        rejected instanceof TypeError && thrown === options && trace === 'plyplypp' &&
            Object.getPrototypeOf(first) === custom && first.format(0) === '1970' &&
            Object.getPrototypeOf(second) === Intl.DateTimeFormat.prototype;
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
            fmt.resolvedOptions().timeZone === 'US/Eastern' &&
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

/// The selected calendar determines leap-month labels, related years
/// and the guest-visible types of the parts.
#[test]
fn leap_months() {
    exercise(
        r"
        var fmt = Intl.DateTimeFormat('en-u-ca-chinese', {
            year: '2-digit', month: 'long', day: 'numeric', era: 'long'
        });
        var d = Date.UTC(2023, 2, 22);
        var p = fmt.formatToParts(d);
        var heb = Intl.DateTimeFormat('en-u-ca-hebrew');
        var date = new Date(Date.UTC(2024, 2, 11));
        fmt.format(d) === 'Second Monthbis 1, 2023(gui-mao)' &&
            p[4].type === 'relatedYear' && p[6].type === 'yearName' &&
            fmt.resolvedOptions().era === undefined &&
            heb.format(d) === '29 Adar 5783' &&
            heb.format(Date.UTC(2024, 2, 10)) === '30 Adar I 5784' &&
            date.toLocaleDateString('en', {calendar: 'HEBREW'}) === '1 Adar II 5784';
        ",
    );
}

/// Compare range endpoints in the selected local calendar. A change of
/// era inside a single Gregorian year still changes the displayed year.
#[test]
fn calendar_ranges() {
    exercise(
        r"
        var fmt = Intl.DateTimeFormat('en', {
            calendar:'japanese', year:'numeric', timeZone:'Asia/Tokyo'
        });
        var t = Date.UTC(2019, 3, 30, 15);
        var p = fmt.formatRangeToParts(t-1, t);
        var lunar = Intl.DateTimeFormat('en-u-ca-chinese', {year:'numeric'});
        var year = Date.UTC(2024, 0, 1);
        var spring = Date.UTC(2024, 1, 10);
        p[0].source === 'startRange' && p[p.length-1].source === 'endRange' &&
            fmt.formatRange(t-1, t) === '31 Heisei – 1 Reiwa' &&
            lunar.formatRange(year-1, year) === '2023(gui-mao)' &&
            lunar.formatRange(spring-1, spring) === '2023(gui-mao) – 2024(jia-chen)';
        ",
    );
}

/// Restored formatters preserve complete Unicode extensions and bound
/// links. Calendar aliases are valid inputs but invalid snapshot tokens.
#[test]
fn restore_calendars() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        r"
        var locale = 'en-u-ca-islamic-umalqura-hc-h24-nu-mathbold';
        var fmt = Intl.DateTimeFormat(locale);
        var bound = fmt.format;
        var civil = Intl.DateTimeFormat(locale, {calendar:'islamicc'});
        var ethiopic = Intl.DateTimeFormat('en', {calendar:'ethiopic-amete-alem'});
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        r"
        bound === fmt.format && fmt.resolvedOptions().locale === locale &&
            bound(0) === '𝟏𝟎/𝟐𝟐/𝟏𝟑𝟖𝟗 AH' &&
            civil.resolvedOptions().locale === 'en-u-hc-h24-nu-mathbold' &&
            civil.resolvedOptions().calendar === 'islamic-civil' &&
            ethiopic.resolvedOptions().calendar === 'ethioaa';
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut sink = Output::new(encoding);
        let saved = realm.snapshot(&mut sink).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut sink.input())).unwrap();
        for r in [&realm, &restored] {
            assert_eq!(run(r.execute(&check)).unwrap(), Value::Boolean(true));
        }
        // Both example codecs use the same tagged bytes for ASCII u8s.
        let token = |text: &str| {
            std::iter::once(u8::try_from(text.len()).unwrap())
                .chain(text.bytes())
                .flat_map(|n| [1, n])
                .collect::<Vec<_>>()
        };
        let name = token("islamic-civil");
        let index = sink
            .bytes()
            .windows(name.len())
            .position(|w| w == name)
            .unwrap();
        for replacement in ["ISLAMIC-CIVIL", "islamicc", "islamic-unknown"] {
            let mut bytes = sink.bytes().to_vec();
            bytes.splice(index..index + name.len(), token(replacement));
            let mut input = snapshot_examples::Input::new(encoding, &bytes);
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &saved, &mut input)),
                Err(jillclimb::SnapshotError::Invalid)
            ));
        }
    }
}

/// The Hong Kong Observatory's 2030 conversion table starts lunar month
/// one on February 3. English ISO styles also retain localized month names.
#[test]
fn recorded_lunar_new_year() {
    exercise(
        r"
        var lunar = Intl.DateTimeFormat('en-u-ca-chinese');
        var iso = Intl.DateTimeFormat('en-u-ca-iso8601', {dateStyle:'full'});
        var t = Date.UTC(2030, 1, 3);
        lunar.format(t) === '1/1/2030' && lunar.format(t-1) === '12/30/2029' &&
            iso.format(t) === '2030 February 3, Sunday';
        ",
    );
}
