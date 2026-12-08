//! Date formatters through guest calls and snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource,
    SnapshotError, SnapshotReader, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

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
        var regional = Intl.DateTimeFormat('de-AT-u-nu-mathbold', {month:'long',day:'numeric'});
        var display = regional.format;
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
            ethiopic.resolvedOptions().calendar === 'ethioaa' &&
            regional.resolvedOptions().locale === 'de-AT-u-nu-mathbold' &&
            display === regional.format && display(0) === '𝟏. Jänner';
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
        for (word, replacements) in [
            (
                "islamic-civil",
                ["ISLAMIC-CIVIL", "islamicc", "islamic-unknown"],
            ),
            ("de-AT", ["de-at", "de", "ar-EG"]),
        ] {
            let name = token(word);
            let index = sink
                .bytes()
                .windows(name.len())
                .position(|w| w == name)
                .unwrap();
            for replacement in replacements {
                let mut bytes = sink.bytes().to_vec();
                bytes.splice(index..index + name.len(), token(replacement));
                let mut input = jillclimb_snapshot_examples::Input::new(encoding, &bytes);
                assert!(matches!(
                    run(Realm::restore(&Local, &policy, &saved, &mut input)),
                    Err(SnapshotError::Invalid)
                ));
            }
        }
    }
}

/// Even an in-bounds locale reference must agree with the formatter's
/// internal slots. A rejected restore leaves the original checkpoint usable.
#[test]
fn restored_locale_reference() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let program = |source: &str| {
            run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap()
        };
        let string = |source: &str| {
            let Value::String(id) = run(realm.execute(&program(source))).unwrap() else {
                panic!("expected a locale string");
            };
            Atom::U32(id.index())
        };
        let locale = string(
            "var f = Intl.DateTimeFormat('de-AT-u-hc-h23', {timeZone:'UTC', hour:'numeric'});
             var display = f.format;
             f.resolvedOptions().locale;",
        );
        let mismatches = [
            "'de'",
            "'de-AT-u'",
            "'de-AT-u-hc-h2'",
            "'de-AT-u-hc-h11'",
            "'de-AT-u-hc-h23-hc-h23'",
            "'de-AT-u-nu-latn-hc-h23'",
        ]
        .map(string);
        let check = program(
            "f.resolvedOptions().locale === 'de-AT-u-hc-h23' &&
             display === f.format && display(0) === '00 Uhr'",
        );
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let saved = realm.snapshot(&mut output).unwrap();
            for replacement in mismatches {
                let mut input = output.input();
                let mut changed = Output::new(encoding);
                let mut previous = None;
                let mut count = 0;
                while let Some(atom) = input.read().unwrap() {
                    // The DateTimeFormat object tag precedes its locale index.
                    if previous == Some(Atom::U8(24)) && atom == locale {
                        changed.write(replacement).unwrap();
                        count += 1;
                    } else {
                        changed.write(atom).unwrap();
                    }
                    previous = Some(atom);
                }
                assert_eq!(count, 1);
                let result = run(Realm::restore(
                    &Local,
                    &policy,
                    &saved,
                    &mut changed.input(),
                ));
                assert!(
                    matches!(result, Err(SnapshotError::Invalid)),
                    "{replacement:?}"
                );
            }
            let restored =
                run(Realm::restore(&Local, &policy, &saved, &mut output.input())).unwrap();
            assert_eq!(run(restored.execute(&check)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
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

/// With no intervening minute, appending a labelled second keeps the
/// standalone hour unit and localizes any fractional digits separately.
#[test]
fn labelled_second_after_hour() {
    exercise(
        r"
        const time = Date.UTC(2025, 0, 5, 3, 4, 5, 98);
        function check(locale, text, digits) {
            const f = Intl.DateTimeFormat(locale, {
                timeZone:'UTC', hourCycle:'h23', hour:'numeric', second:'numeric',
                fractionalSecondDigits:digits
            });
            const p = f.formatToParts(time);
            const types = digits === undefined ? 'hour,literal,second,literal' :
                'hour,literal,second,literal,fractionalSecond,literal';
            return f.resolvedOptions().fractionalSecondDigits === digits &&
                p.map(x => x.type).join() === types &&
                p.map(x => x.value).join('') === text && f.format(time) === text;
        }
        check('de', '03 Uhr (Sekunde: 5)') &&
            check('fr', '03 h (seconde: 5)') &&
            check('ja', '3時 (秒: 5)') && check('zh', '3时 (秒: 5)') &&
            check('ar-EG', '٠٣ (الثواني: ٥)') &&
            check('fr', '03 h (seconde: 5,0)', 1) &&
            check('de-AT', '03 Uhr (Sekunde: 5,09)', 2) &&
            check('ar-EG', '٠٣ (الثواني: ٥٫٠٩٨)', 3);
        ",
    );
}

/// Filtering and construction agree on canonical prefixes. All list
/// entries are read before any option, even after a regional match.
#[test]
fn regional_selection() {
    exercise(
        r"
        const D = Intl.DateTimeFormat;
        const names = D.supportedLocalesOf(['qaa','DE-at','de-AT','ar-EG','ja-JP','zh-u-ca-chinese']);
        let log = '';
        const locales = {length:3, 0:'qaa', 1:'DE-at-u-hc-h11-nu-arab', get 2(){log+='l'; return 'en'}};
        const f = D(locales, {get hour12(){log+='o'; return false}, hour:'2-digit',
                              minute:'2-digit', timeZone:'UTC'});
        const r = f.resolvedOptions();
        log === 'lo' && names.join() === 'de-AT,ar-EG,ja-JP,zh-u-ca-chinese' &&
            r.locale === 'de-AT-u-nu-arab' && r.hourCycle === 'h23' &&
            f.format(3600000) === '٠١:٠٠' &&
            D('ja', {hour:'numeric',hour12:true}).resolvedOptions().hourCycle === 'h11' &&
            D('fr-u-hc-h24',{timeStyle:'short'}).format(0) === '24:00' &&
            D('ar-EG',{calendar:'iso8601'}).format(0) === '١٩٧٠-٠١-٠١';
        ",
    );
}

/// A standalone hour can have a locale-specific suffix. Long date and short
/// time styles use a connector without merging the year and hour parts.
#[test]
fn regional_clock_literals() {
    exercise(
        r"
        const time = Date.UTC(2025, 0, 5, 3, 4);
        function matches(locale, options, types, text) {
            options.timeZone = 'UTC';
            options.hourCycle = 'h23';
            const f = Intl.DateTimeFormat(locale, options);
            const p = f.formatToParts(time);
            return p.map(x => x.type).join() === types &&
                p.map(x => x.value).join('') === text && f.format(time) === text;
        }
        const hour = {hour:'numeric'};
        const style = {dateStyle:'long', timeStyle:'short', numberingSystem:'latn'};
        const fields = 'day,literal,month,literal,year,literal,hour,literal,minute';
        matches('de', hour, 'hour,literal', '03 Uhr') &&
            matches('fr', hour, 'hour,literal', '03 h') &&
            matches('ja', hour, 'hour,literal', '3時') &&
            matches('zh', hour, 'hour,literal', '3时') &&
            matches('ar-EG', hour, 'hour', '٠٣') &&
            matches('de-AT', style, fields, '5. Jänner 2025 um 03:04') &&
            matches('fr', style, fields, '5 janvier 2025 à 03:04') &&
            matches('ar', style, fields, '5 يناير 2025 في 03:04');
        ",
    );
}

/// A Japanese short weekday is enclosed only alongside other date fields.
/// The late-night period spans midnight, while noon matches an exact time.
#[test]
fn japanese_weekday_and_day_period() {
    exercise(
        r"
        const D = Intl.DateTimeFormat;
        const sunday = Date.UTC(2025, 0, 5);
        const day = D('ja', {timeZone:'UTC', weekday:'short'});
        const date = D('ja', {timeZone:'UTC', weekday:'short', year:'numeric',
                              month:'long', day:'numeric'});
        const clock = D('ja', {timeZone:'UTC', hour:'numeric', minute:'numeric',
                               hourCycle:'h11', dayPeriod:'long'});
        function at(minute, period, text) {
            const time = minute * 60000;
            const p = clock.formatToParts(time);
            return p.map(x => x.type).join() === 'dayPeriod,hour,literal,minute' &&
                p[0].value === period && p.map(x => x.value).join('') === period + text &&
                clock.format(time) === period + text;
        }
        const p = date.formatToParts(sunday);
        day.format(sunday) === '日' && date.format(sunday) === '2025年1月5日(日)' &&
            p.map(x => x.type).join() === 'year,literal,month,literal,day,literal,weekday,literal' &&
            p.map(x => x.value).join('') === date.format(sunday) &&
            at(-61, '夜', '10:59') && at(-60, '夜中', '11:00') &&
            at(0, '夜中', '0:00') && at(1, '夜中', '0:01') &&
            at(239, '夜中', '3:59') && at(240, '朝', '4:00') &&
            at(720, '正午', '0:00') && at(721, '昼', '0:01');
        ",
    );
}

/// The formatter, Date and Temporal share localized date patterns.
/// Parts retain month and cyclic-year boundaries, including literal units.
#[test]
fn regional_fields() {
    exercise(
        r"
        const D = Intl.DateTimeFormat;
        const time = Date.UTC(2025,0,5,3,4,5);
        const opts = {weekday:'short',month:'long',day:'numeric',timeZone:'UTC'};
        const date = new Date(time);
        const iso = Temporal.PlainDate.from('2025-01-05');
        const japanese = D('ja', {dateStyle:'full',timeStyle:'full', timeZone:'UTC'});
        const lunar = D('zh-u-ca-chinese',{year:'numeric',timeZone:'UTC'});
        const years = lunar.formatToParts(time);
        const parts = japanese.formatRangeToParts(time, time+86400000);
        date.toLocaleDateString('de-AT', opts) === 'So., 5. Jänner' &&
            iso.toLocaleString('de', opts) === 'So., 5. Januar' &&
            D('fr', opts).format(time) === 'dim. 5 janvier' &&
            japanese.format(time) === '2025年1月5日日曜日 3時04分05秒 協定世界時' &&
            parts.map(p=>p.value).join('') === japanese.formatRange(time, time+86400000) &&
            parts.some(p=>p.type === 'literal' && p.source === 'shared' && p.value === '～') &&
            lunar.format(time) === '2024甲辰年' &&
            years.map(p=>p.type).join() === 'relatedYear,yearName,literal' &&
            years.map(p=>p.value).join('') === lunar.format(time);
        ",
    );
}
