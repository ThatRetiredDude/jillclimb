//! Public embedding regressions for ECMA-402 display names.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Compile once. Locale entries, getters and string conversions run once
/// in order in both realms, including a nested call to the same service.
#[test]
fn observable_reads() {
    let source = String::from(
        r"
        let log = '';
        const locales = {
            get length() { log += 'L'; return 2; },
            get 0() { log += '0'; return 'en'; },
            get 1() { log += '1'; return 'fr'; }
        };
        const data = {
            get localeMatcher() { log += 'm'; return 'lookup'; },
            get style() { log += 's'; return 'short'; },
            get type() {
                log += 't';
                return {toString() {
                    log += new Intl.DisplayNames('en',{type:'region',style:'short'}).of('us');
                    return 'language';
                }};
            },
            get fallback() { log += 'f'; return 'none'; },
            get languageDisplay() { log += 'd'; return 'standard'; }
        };
        const names = new Intl.DisplayNames(locales, Object.create(data));
        const code = {};
        code[Symbol.toPrimitive] = function(hint){ log += hint; return 'en-UK'; };
        const label = names.of(code);
        const info = names.resolvedOptions();
        const keys = Object.keys(info);
        info.style = 'narrow';
        label === 'English (UK)' && names.of('qq') === undefined &&
            names.resolvedOptions().style === 'short' &&
            info.locale === 'en' && info.type === 'language' && info.fallback === 'none' &&
            info.languageDisplay === 'standard' && log === 'L01mstUSfdstring' &&
            keys.length === 5 && keys[0] === 'locale' && keys[1] === 'style' &&
            keys[2] === 'type' && keys[3] === 'fallback' && keys[4] === 'languageDisplay';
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

/// Wrong brands, a missing type and primitive options raise `TypeError`.
/// Supplied invalid strings raise `RangeError` even when fallback is disabled.
#[test]
fn validation_order() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate("var D = Intl.DisplayNames; var f = new D('en',{ type:'region', fallback:'none' });")
        .unwrap();
    for (source, kind) in [
        ("D('bad_tag')", ErrorKind::Type),
        ("new D(['en', 'bad_tag'])", ErrorKind::Range),
        ("new D('en', 1)", ErrorKind::Type),
        ("new D('en', { type: undefined })", ErrorKind::Type),
        ("new D('en', {type:{toString(){}}})", ErrorKind::Range),
        (
            "new D('en', {type:'region', languageDisplay:'auto'})",
            ErrorKind::Range,
        ),
        ("f.of('USA')", ErrorKind::Range),
        ("f.of(Symbol.iterator)", ErrorKind::Type),
        ("D.prototype.of({toString(){throw 11;}})", ErrorKind::Type),
        ("D.prototype.resolvedOptions()", ErrorKind::Type),
    ] {
        let result = evaluate(source);
        let Err(ExecutionError::Exception(value)) = result else {
            panic!("{source} returned {result:?}")
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind), "{source}");
    }
    assert_eq!(
        evaluate(
            r"
        let stop = {};
        let seen = false;
        try { new D('en', { get style(){throw stop;}, get type(){throw 42;} }); }
        catch (e) {seen = e === stop;}
        seen && !('languageDisplay' in f.resolvedOptions()) && f.of('qx') === undefined;
    "
        )
        .unwrap(),
        Value::Boolean(true)
    );
}

/// Every kind of display name and aliases of the service keep the same
/// settings and fuel usage through both snapshot encodings.
#[test]
fn restored_names() {
    let policy = Policy::default();
    let compile_script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let first = compile_script(
        r"
        function names(type,style) {
            return new Intl.DisplayNames('en-u-ca-hebrew', { type: type, style: style });
        }
        var lang = names('language'), reg = names('region'), cur = names('currency');
        var us = new Intl.DisplayNames('EN-us-u-ca-hebrew', { type: 'language' });
        var cal = names('calendar'), script = names('script');
        var field = names('dateTimeField', 'narrow');
        var saved = { field: field, lang: lang, of: reg.of };
        var ar = new Intl.DisplayNames('ar-EG', { type: 'currency', fallback: 'none' });
        var es = new Intl.DisplayNames('es-419', { type: 'region', style: 'short' });
        var fr = new Intl.DisplayNames('fr', { type: 'language', languageDisplay: 'standard' });
    ",
    );
    let later = compile_script(
        r"
        saved.lang === lang && saved.field === field && saved.of === reg.of &&
        us.resolvedOptions().locale === 'en-US' && us.of('fr') === 'French' &&
        lang.resolvedOptions().locale === 'en' && lang.of('iw') === 'Hebrew' &&
        reg.of(419) === 'Latin America' && reg.of('Qx') === 'QX' &&
        cal.of('GREGORY') === 'Gregorian Calendar' && script.of('latn') === 'Latin' &&
        cur.of('uSD') === 'US Dollar' && field.of('weekOfYear') === 'wk' &&
        ar.resolvedOptions().locale === 'ar' && ar.of('USD') === 'دولار أمريكي' &&
        ar.of('QWX') === undefined && es.resolvedOptions().locale === 'es' &&
        es.of('GB') === 'RU' && fr.resolvedOptions().locale === 'fr' &&
        fr.of('en-UK') === 'anglais (Royaume-Uni)';
    ",
    );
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
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let live = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let copy = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            live.budget().used(Resource::Fuel),
            copy.budget().used(Resource::Fuel)
        );
    }
}

/// Static filtering uses the borrowed method's service. All list entries
/// are converted before the matcher can mutate them or reenter the constructor.
#[test]
fn locale_selection() {
    let source = r"
        const D = Intl.DisplayNames;
        let log = '';
        function requests() {
            return {
                length: 5, 0:'de', 1:'FRE-ca', 2:'fr-CA', 3:'es-419-u-nu-latn',
                get 4() {
                    log += 'l';
                    return { toString() { log += 't'; return 'ar'; } };
                }
            };
        }
        const tags = requests();
        const options = {
            type: 'region',
            get localeMatcher() {
                log += 'm';
                tags[1] = 'invalid_tag';
                const nested = new D(new Intl.Locale('es-MX'), {type:'region'});
                if (nested.of('FR') !== 'Francia') throw 'locale';
                return 'lookup';
            }
        };
        const result = D.supportedLocalesOf.call(Intl.NumberFormat, tags, options);
        const service = new D(requests(), options);
        let rejected = false;
        try { new D(['ar', 'invalid_tag'], options); }
        catch (e) { rejected = e instanceof RangeError; }
        const fallback = new D('qaa', {type:'script'});
        rejected && log === 'ltmltm' && result.length === 3 && result[0] === 'fr-CA'
            && result[1] === 'es-419-u-nu-latn' && result[2] === 'ar'
            && service.resolvedOptions().locale === 'fr' && service.of('gb') === 'Royaume-Uni'
            && fallback.resolvedOptions().locale === 'en' && fallback.of('latn') === 'Latin';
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

/// Nested conversions suspend in guest frames. Each resumed translation
/// uses the original locale on a small, fixed native stack.
#[test]
fn nested_conversions() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r"
                const f = new Intl.DisplayNames('fr', {type:'language'});
                let n = 80;
                const code = {toString() {
                    if (--n > 0 && f.of(code) !== 'anglais britannique (latin)') throw n;
                    return 'en-Latn-UK';
                }};
                f.of(code) === 'anglais britannique (latin)' && n === 0;
            ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A proxy revoked during a prototype trap permits an object result.
/// Realm fallback for a primitive fails before tag or option conversion.
#[test]
fn intercepted_constructors() {
    let source = r"
        let log = '';
        const tag = { toString() { log += 't'; return 'iw'; } };
        const opts = { get type() { log += 'o'; return 'region'; } };
        const custom = {};
        function target(value) {
            const pair = Proxy.revocable(function() {}, {
                get(base, key) {
                    log += key;
                    pair.revoke();
                    return value;
                }
            });
            return pair.proxy;
        }
        function invoke(C, args) {
            let caught = false;
            try { Reflect.construct(C, args, target(0)); }
            catch (e) { caught = e instanceof TypeError; }
            if (!caught) throw 1;
            return Reflect.construct(C, args, target(custom));
        }
        Reflect.get = function() { throw 2; };
        const loc = invoke(Intl.Locale, [tag]);
        const names = invoke(Intl.DisplayNames, [[tag], opts]);
        log === 'prototypeprototypetprototypeprototypeto' &&
            Object.getPrototypeOf(loc) === custom && Object.getPrototypeOf(names) === custom &&
            Intl.Locale.prototype.toString.call(loc) === 'he' &&
            Intl.DisplayNames.prototype.of.call(names, 419) === 'Latin America';
    ";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// With code fallback disabled, every advertised calendar has an English
/// name. Well-formed unknown codes and malformed codes remain distinct.
#[test]
fn advertised_calendars() {
    let source = r"
        const labels = new Intl.DisplayNames('en', { type: 'calendar', fallback: 'none' });
        const ids = Intl.supportedValuesOf('calendar');
        let found = 0;
        for (const id of ids) {
            const value = labels.of(id);
            if (typeof value === 'string' && value !== '' && value !== id) found++;
        }
        let malformed = false;
        try { labels.of('gregorian'); } catch (e) { malformed = e instanceof RangeError; }
        malformed && labels.of('qqqqqq') === undefined && labels.of('gregory') === 'Gregorian Calendar'
            && ids.length > 0 && found === ids.length;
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
