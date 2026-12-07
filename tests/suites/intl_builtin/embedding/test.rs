//! Unicode services exercised through the public compiler and execution API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile, export_cache,
    import_cache,
};

/// One program can run in independent realms after dropping its input.
/// The boundary on the astral character uses its UTF-16 offset.
#[test]
fn unicode_in_isolated_realms() {
    let source = String::from(
        r"
        const input = 'A\u030a\u{10400}\ud800'.normalize();
        const segmenter = new Intl.Segmenter('en', {granularity: 'grapheme'});
        const pieces = segmenter.segment(input);
        const mid = pieces.containing(2);
        const iterator = pieces[Symbol.iterator]();
        const first = iterator.next();
        const second = iterator.next();
        const third = iterator.next();
        !first.done && first.value.segment === '\u00c5' &&
            second.value.index === 1 && mid.segment === '\u{10400}' &&
            mid.input === input && mid !== second.value &&
            third.value.segment === '\ud800' && iterator.next().done;
    ",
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
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Locale aliases and extensions follow the same rules for both guest
/// entry points, with deterministic English prefix lookup.
#[test]
fn canonical_lists() {
    let policy = Policy::default();
    let source = r"
        const requested = ['iw', 'HE', 'eng-us-u-NU-latn', 'en'];
        const all = Intl.getCanonicalLocales(requested);
        const found = Intl.Segmenter.supportedLocalesOf(requested, {localeMatcher: 'lookup'});
        all.length === 3 && all[0] === 'he' && all[1] === 'en-US-u-nu-latn' &&
            found.length === 2 && found[0] === all[1] && found[1] === 'en';
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A proxy's prototype trap precedes locale reads. A revoked new target
/// can provide an object but cannot supply the realm for a default prototype.
#[test]
fn segmenter_prototype() {
    let source = r"
        const S = Intl.Segmenter, sentinel = {}, custom = Object.create(S.prototype);
        let trace = '';
        const locales = {get length(){ trace += 'L'; return 0; }};
        const options = {get granularity(){ trace += 'G'; return 'word'; }};
        function make(value) {
            const rev = Proxy.revocable(function(){}, {
                get(target, key, receiver) {
                    if (key !== 'prototype' || receiver !== rev.proxy) throw 1;
                    trace += 'P';
                    rev.revoke();
                    if (value === sentinel) throw sentinel;
                    return value;
                }
            });
            return Reflect.construct(S, [locales, options], rev.proxy);
        }
        try { make(sentinel); throw 2; } catch (e) { if (e !== sentinel) throw e; }
        try { make(42); throw 3; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        const s = make(custom);
        Object.getPrototypeOf(s) === custom && s.resolvedOptions().granularity === 'word'
            && trace === 'PPPLG';
    ";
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

/// Language and option errors reach the embedder as typed guest
/// exceptions, and the realm remains usable for the next evaluation.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        ("'text'.normalize('nfc')", ErrorKind::Range),
        ("Intl.supportedValuesOf('Unit')", ErrorKind::Range),
        ("Intl.supportedValuesOf(Symbol.iterator)", ErrorKind::Type),
        ("Intl.Segmenter('en')", ErrorKind::Type),
        (
            "new Intl.Segmenter(['en','bad_tag'], null)",
            ErrorKind::Range,
        ),
        (
            "Intl.Segmenter.supportedLocalesOf('en', null)",
            ErrorKind::Type,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(exception)) = run(realm.execute(&program)) else {
            panic!("expected guest exception from {source}");
        };
        assert_eq!(realm.error_kind(exception).unwrap(), Some(kind));
    }
}

/// Each inventory call returns a fresh ordinary array in code unit
/// order, independent of guest mutations to earlier results.
#[test]
fn supported_units() {
    let source = r"
        const units = Intl.supportedValuesOf('unit');
        const other = Intl.supportedValuesOf('unit');
        units[1] = 'replaced';
        units !== other && units.length === 45 &&
            units[0] === 'acre' && units[44] === 'year' && other[1] === 'bit';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The canonical calendar inventory agrees with `Intl.DateTimeFormat` and Temporal.
/// Aliases are accepted on input and omitted from the returned list.
#[test]
fn calendar_inventory() {
    let source = r"
        const ids = Intl.supportedValuesOf('calendar');
        const expected = [
            'buddhist', 'chinese', 'coptic', 'dangi', 'ethioaa', 'ethiopic',
            'gregory', 'hebrew', 'indian', 'islamic-civil', 'islamic-tbla',
            'islamic-umalqura', 'iso8601', 'japanese', 'persian', 'roc'
        ];
        const date = new Temporal.PlainDate(2026, 7, 1);
        function resolves(input, name) {
            const f = new Intl.DateTimeFormat('en', {calendar: input});
            return f.resolvedOptions().calendar === name &&
                date.withCalendar(input).calendarId === name;
        }
        let count = 0;
        for (let i = 0; i < ids.length; ++i) {
            if (ids[i] === expected[i] && resolves(ids[i], ids[i])) ++count;
        }
        ids.length === expected.length && resolves('islamicc', 'islamic-civil') &&
            resolves('ethiopic-amete-alem', 'ethioaa') && count;
    ";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(16.0));
    }
}

/// Supported simple digit alphabets are ordered by code unit and do not
/// depend on the host locale or the selected resource preset.
#[test]
fn numbering_systems() {
    let source = r"
        const systems = Intl.supportedValuesOf('numberingSystem');
        let sorted = true;
        let han = false;
        let bold = false;
        for (let i = 1; i < systems.length; ++i) {
            if (systems[i - 1] >= systems[i]) sorted = false;
            if (systems[i] === 'hanidec') han = true;
            if (systems[i] === 'mathbold') bold = true;
        }
        sorted && han && bold && systems.length === 78 &&
            systems[0] === 'adlm' && systems[77] === 'wcho';
    ";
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

/// Primary time zone identifiers include UTC and preserve country boundaries.
/// Link spellings such as US/Eastern are absent from this sorted inventory.
#[test]
fn primary_time_zones() {
    let source = r"
        const zones = Intl.supportedValuesOf('timeZone');
        let valid = true;
        let found = 0;
        for (let i = 0; i < zones.length; ++i) {
            const zone = zones[i];
            if (i > 0 && zones[i - 1] >= zone) valid = false;
            if (zone === 'UTC' || zone === 'America/New_York' ||
                zone === 'Atlantic/Reykjavik') found += 1;
            if (zone === 'US/Eastern' || zone === 'Etc/GMT') valid = false;
        }
        valid && found === 3 && zones.length === 450;
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Enumerated Intl options use the exact post-coercion spelling. Collation
/// types instead undergo Unicode extension canonicalization.
#[test]
fn exact_option_names() {
    let source = r"
        function check(resolve, name) {
            let reads = 0;
            if (resolve({toString() { reads++; return name; }}) !== name || reads !== 1)
                return false;
            const invalid = [name.toUpperCase(), name.slice(1), name + '\0', name + '\ud800'];
            for (const value of invalid) {
                try { resolve(value); return false; }
                catch (error) { if (!(error instanceof RangeError)) return false; }
            }
            const sentinel = {};
            try { resolve({toString() { throw sentinel; }}); return false; }
            catch (error) { return error === sentinel; }
        }
        check(x => Intl.Collator('en', {caseFirst: x}).resolvedOptions().caseFirst, 'upper') &&
            check(x => Intl.DateTimeFormat('en', {month: x}).resolvedOptions().month, 'long') &&
            check(x => new Intl.DisplayNames('en', {type: 'language', style: x})
                .resolvedOptions().style, 'narrow') &&
            check(x => new Intl.DisplayNames('en', {type: x})
                .resolvedOptions().type, 'dateTimeField') &&
            check(x => Intl.NumberFormat('en', {notation: x})
                .resolvedOptions().notation, 'scientific') &&
            Intl.Collator('en', {collation: 'EoR'}).resolvedOptions().collation === 'eor';
    ";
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

/// Prefix selection retains the canonical supported profile. All locale
/// reads precede the option getters, including after the first match.
#[test]
fn segmenter_selection() {
    let source = r"
        var order = '';
        var tags = {length:3, 0:'qaa', get 1(){order += 'a'; return 'sh-RS'},
                    get 2(){order += 'b'; return 'de'}};
        var s = new Intl.Segmenter(tags, {
            get localeMatcher(){order += 'c'; return 'lookup'},
            get granularity(){order += 'd'; return 'word'}
        });
        var first = s.segment('људи, džak').containing(1);
        var full = Intl.Segmenter.supportedLocalesOf(['sh-RS-u-ss-standard', 'qaa', 'AR']);
        order === 'abcd' && s.resolvedOptions().locale === 'sr-Latn' &&
            first.segment === 'људи' && first.isWordLike &&
            full.join() === 'sr-Latn-RS-u-ss-standard,ar' &&
            new Intl.Segmenter('en-us-u-ss-standard').resolvedOptions().locale === 'en-US' &&
            new Intl.Segmenter('qaa').resolvedOptions().locale === 'en';
    ";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A suspended presence check can change a later element. An early locale
/// match cannot hide a subsequent thrown identity or run option getters.
#[test]
fn iterate_past_a_resumed_match() {
    let options = CompileOptions::default();
    let policy = Policy::default();
    let source = String::from(
        r"
        let log = '';
        const marker = {};
        const target = {
            get length() {
                log += 'L';
                return {valueOf() { log += 'N'; return 3; }};
            },
            0: { toString() {
                log += 'S';
                return new Intl.ListFormat(['en']).resolvedOptions().locale;
            }}
        };
        const list = new Proxy(target, {
            has(t,k) {
                log += 'h' + k;
                if (k === '1') t[2] = {toString() { log += 'X'; throw marker; }};
                return k in t;
            },
            get(t,k) { if (k !== 'length') log += 'g' + k; return t[k]; }
        });
        const opts = {get localeMatcher() { log += 'M'; return 'lookup'; }};
        let first = false;
        try { new Intl.NumberFormat(list, opts); }
        catch(e) { first = e === marker && log === 'LNh0g0Sh1h2g2X'; }
        log = '';
        let second = false;
        try { Intl.ListFormat.supportedLocalesOf(list, opts); }
        catch(e) { second = e === marker && log === 'LNh0g0Sh1h2g2X'; }
        first && second
    ",
    );
    let fresh = run(compile(&Local, &source, options, &policy)).unwrap();
    let cached = run(import_cache(
        &Local,
        &source,
        options,
        &policy,
        &mut export_cache(&fresh),
    ))
    .unwrap();
    drop(source);
    for program in [&fresh, &cached] {
        for preset in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &preset);
            assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
        }
    }
}
