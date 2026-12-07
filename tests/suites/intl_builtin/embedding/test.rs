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

/// Enumeration includes supported historical codes and omits unnamed codes.
/// Mutating a returned list cannot change later lists or formatting services.
#[test]
fn supported_currency_names() {
    let source = r"
        const names = new Intl.DisplayNames('en', {type: 'currency', fallback: 'none'});
        const codes = Intl.supportedValuesOf('currency');
        for (const c of ['ADP', 'DEM', 'USD', 'ZWR']) {
            const fmt = new Intl.NumberFormat('en', {style: 'currency', currency: c});
            if (!codes.includes(c) || typeof names.of(c) !== 'string' ||
                    fmt.resolvedOptions().currency !== c) throw c;
        }
        codes[0] = 'XAD';
        const fresh = Intl.supportedValuesOf('currency');
        fresh[0] === 'ADP' && names.of('ADP') === 'Andorran Peseta' &&
            names.of('XAD') === undefined && !fresh.includes('XAD');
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

fn check_segmentation(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Hebrew letter pairs join across a double quote and ignored marks (WB7b/c).
/// CRLF stays together. A following Latin letter must not join the same way.
#[test]
fn hebrew_word_lookahead() {
    let source = r"
        const input = 'א\u0022\u0301ב\r\nא\u0022\u0301z';
        const words = new Intl.Segmenter('en', {granularity: 'word'}).segment(input);
        const it = words[Symbol.iterator]();
        function part(start, text, word) {
            const row = it.next();
            const end = words.containing(start + text.length - 1);
            return !row.done && row.value.input === input && row.value.index === start &&
                row.value.segment === text && row.value.isWordLike === word &&
                end.index === start && end.segment === text && end.isWordLike === word;
        }
        part(0, 'א\u0022\u0301ב', true) && part(4, '\r\n', false) &&
            part(6, 'א', true) && part(7, '\u0022\u0301', false) &&
            part(9, 'z', true) && it.next().done;
    ";
    check_segmentation(source);
}

/// Both CLDR Greek question marks terminate SB8 lookahead before a later
/// lowercase letter. End of input must also stop the search.
#[test]
fn greek_sentence_lookahead() {
    let source = r"
        const options = {granularity: 'sentence'};
        const el = new Intl.Segmenter('el', options);
        const en = new Intl.Segmenter('en', options);
        function check(mark) {
            const middle = '0' + mark + ' ';
            const text = 'A. ' + middle + 'b';
            const s = el.segment(text);
            const first = s.containing(0), second = s.containing(4), last = s.containing(6);
            return en.segment(text).containing(3).segment === text &&
                first.segment === 'A. ' && second.segment === middle && second.index === 3 &&
                last.segment === 'b' && last.index === 6 && !('isWordLike' in second);
        }
        check(';') && check('\u037e') &&
            en.segment('A. 0').containing(3).segment === '0' &&
            en.segment('A. 0b').containing(3).segment === 'A. 0b';
    ";
    check_segmentation(source);
}

/// Wrong object brands fail before coercing arguments. Successful segmentation
/// of a number retains the converted string as the input.
#[test]
fn segmenter_brands_before_coercion() {
    let source = r"
        const s = new Intl.Segmenter('en');
        const parts = s.segment(123), it = parts[Symbol.iterator]();
        const second = parts.containing(1);
        let calls = 0;
        const probe = {
            toString() { calls++; return 'x'; },
            valueOf() { calls++; return 1; }
        };
        function rejected(method, receiver) {
            try { method.call(receiver, probe); return false; }
            catch (error) { return error instanceof TypeError; }
        }
        second.input === '123' && second.index === 1 && second.segment === '2' &&
            rejected(s.segment, parts) && rejected(parts.containing, s) &&
            rejected(s.resolvedOptions, it) && rejected(parts[Symbol.iterator], it) &&
            rejected(it.next, parts) && calls === 0 && it.next().value.index === 0;
    ";
    check_segmentation(source);
}

/// Coercion can advance an independent iterator and then throw. Each
/// completed step publishes a fresh record and advances only its own cursor.
#[test]
fn nested_segment_iteration() {
    let source = r"
        const parts = new Intl.Segmenter('en').segment('a\u0301\u{10400}');
        const a = parts[Symbol.iterator](), b = parts[Symbol.iterator]();
        const sentinel = {};
        let first, trace = '';
        const match = parts.containing({valueOf() {
            trace += 'a';
            first = a.next().value;
            first.index = 99;
            return 3;
        }});
        try {
            parts.containing({valueOf() {
                trace += b.next().value.index;
                throw sentinel;
            }});
        } catch (e) {
            if (e === sentinel) trace += '!';
        }
        const second = a.next(), other = b.next();
        const end = a.next(), again = a.next();
        trace === 'a0!' && first.segment === 'a\u0301' && first.index === 99 &&
            match.index === 2 && match.segment === '\u{10400}' &&
            !second.done && !other.done && second.value.index === 2 &&
            other.value.segment === match.segment && second.value !== match &&
            other.value !== second.value && end !== again && end.done && again.done &&
            again.value === undefined && b.next().done;
    ";
    check_segmentation(source);
}

/// Nested Intl calls keep their own coercion hint and destination.
/// Iterator operations and `resolvedOptions` ignore extra arguments.
#[test]
fn nested_intl_arguments() {
    let source = r"
        const s = new Intl.Segmenter('en');
        const ignored = { [Symbol.toPrimitive]() { throw 'unexpected conversion'; } };
        let trace = '';
        const arg = {
            [Symbol.toPrimitive](hint) {
                trace += hint;
                return hint === 'string' ? 'calendar' : 2;
            }
        };
        const parts = s.segment(arg);
        const it = parts[Symbol.iterator](ignored);
        const values = Intl.supportedValuesOf({
            [Symbol.toPrimitive](hint) {
                trace += hint;
                const found = parts.containing(arg);
                if (found.segment !== 'l' || found.index !== 2) throw 'wrong segment';
                return found.input;
            }
        });
        const first = it.next(ignored).value;
        first.index === 0 && first.segment === 'c' &&
            values.includes('gregory') && s.resolvedOptions(ignored).granularity === 'grapheme' &&
            trace === 'stringstringnumber';
    ";
    check_segmentation(source);
}

/// Symbols returned by a coercion hook or supplied directly produce a
/// catchable `TypeError`. A failed index conversion cannot advance an iterator.
#[test]
fn rejected_intl_arguments() {
    let source = r"
        const s = new Intl.Segmenter('en');
        const parts = s.segment('ab');
        const it = parts[Symbol.iterator]();
        let hints = '';
        const bad = { [Symbol.toPrimitive](hint) {
            hints += hint;
            return Symbol.iterator;
        }};
        function rejected(call, value) {
            try { call(value); return false; }
            catch (error) { return error instanceof TypeError; }
        }
        for (const value of [Symbol.iterator, bad]) {
            if (!rejected(x => s.segment(x), value) ||
                !rejected(x => parts.containing(x), value) ||
                !rejected(x => Intl.supportedValuesOf(x), value) ||
                !rejected(x => new Intl.Segmenter('en', {granularity: x}), value))
                throw 'expected a TypeError';
        }
        hints === 'stringnumberstringstring' &&
            rejected(x => parts.containing(x), 1n) && it.next().value.index === 0;
    ";
    check_segmentation(source);
}
