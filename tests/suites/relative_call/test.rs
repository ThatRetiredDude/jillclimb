//! Relative times through the public compiler and realm APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// One compiled script runs in independent realms. Mutating the
/// constructor and resolved options cannot change a formatter's slots.
#[test]
fn isolated_time() {
    let source = String::from(
        r"
        const t = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
        const r = t.resolvedOptions();
        const keys = Object.keys(r).join();
        r.style = 'narrow';
        Intl.PluralRules = null;
        Intl.NumberFormat = null;
        const parts = t.formatToParts(1234.5, 'days');
        const y = t.formatToParts(-1, 'days');
        keys === 'locale,style,numeric,numberingSystem' &&
            r !== t.resolvedOptions() && r.locale === 'en' &&
            r.numeric === 'auto' && r.numberingSystem === 'latn' &&
            t.format(-0, 'days') === 'today' &&
            t.format(-1.0001, 'quarter') === '1 quarter ago' &&
            t.format(1.0005, 'hours') === 'in 1 hour' &&
            parts.length === 7 && parts[0].type === 'literal' &&
            !Object.hasOwn(parts[0], 'unit') && parts[1].unit === 'day' &&
            parts[2].type === 'group' && parts[2].unit === 'day' &&
            Object.keys(parts[2]).join() === 'type,value,unit' &&
            y.length === 1 && y[0].type === 'literal' &&
            !Object.hasOwn(y[0], 'unit') && y[0].value === 'yesterday';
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

/// Locale and option reads interleave with guest conversions. The
/// formatter accepts inherited getters and observes subsequent mutations.
#[test]
fn observable_inputs() {
    let source = r"
        let log = '';
        const locales = { length: { valueOf() { log += 'a'; return 2; } } };
        Object.defineProperty(locales, '0', {get() {
            log += 'b';
            locales[1] = { toString() { log += 'c'; return 'eng-US-u-nu-thai'; } };
            return 'fr';
        }});
        const opts = Object.create({
            get localeMatcher() { log += 'd'; return 'lookup'; },
            get numberingSystem() { log += 'e'; return 'arab'; },
            get style() {
                log += 'f';
                return { toString() {log += 'g'; return 'short';} };
            },
            get numeric() { log += 'h'; return 'auto'; }
        });
        const t = new Intl.RelativeTimeFormat(locales, opts);
        const amount = { valueOf() { log += 'i'; return '-1234.5'; } };
        const unit = { toString() { log += 'j'; return 'quarters'; } };
        const text = t.format(amount, unit);
        const r = t.resolvedOptions();
        log === 'abcdefghij' && text === '١٬٢٣٤٫٥ qtrs. ago' &&
            r.locale === 'en-US' && r.numberingSystem === 'arab' &&
            r.style === 'short' && r.numeric === 'auto';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Primitive options retain a single wrapper when an inherited getter
/// observes it. Identical digit overrides preserve the requested extension.
#[test]
fn inherited_options() {
    let source = r"
        let wrapper;
        Object.defineProperty(Number.prototype, 'localeMatcher', {get() {
            wrapper = this;
            this.style = 'narrow';
            this.numberingSystem = 'THAI';
        }});
        Object.defineProperty(Number.prototype, 'numeric', {get() {
            if (this !== wrapper) throw 1;
            return 'auto';
        }});
        const t = new Intl.RelativeTimeFormat('en-US-u-nu-thai', 7);
        const names = Intl.RelativeTimeFormat.supportedLocalesOf(['zz', 'eng-us', 'en-US']);
        names.length === 1 && names[0] === 'en-US' &&
            t.resolvedOptions().locale === 'en-US-u-nu-thai' &&
            t.format(2, 'minutes') === 'in ๒m' && t.format(0, 'second') === 'now';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Invalid receivers fail before argument conversion. A non-finite
/// number fails after unit conversion, so an earlier unit throw survives.
#[test]
fn abrupt_inputs() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    eval(
        r"
        var F = Intl.RelativeTimeFormat, t = new F();
        var hook = { valueOf() { throw false; }, toString() { throw true; } };
    ",
    )
    .unwrap();
    for (source, expected) in [
        ("F([hook])", ErrorKind::Type),
        ("new F(['en','bad_tag'], null)", ErrorKind::Range),
        ("new F('en', null)", ErrorKind::Type),
        (
            "new F('en', {localeMatcher:'LOOKUP',style:hook})",
            ErrorKind::Range,
        ),
        (
            "new F('en', {numberingSystem:'la-tn',style:hook})",
            ErrorKind::Range,
        ),
        ("new F('en', {style:'LONG',numeric:hook})", ErrorKind::Range),
        ("new F('en', {numeric:{ toString() {} }})", ErrorKind::Range),
        ("F.prototype.format(hook,hook)", ErrorKind::Type),
        (
            "t.formatToParts.call(Object.create(t), hook, hook)",
            ErrorKind::Type,
        ),
        ("t.format(42n,hook)", ErrorKind::Type),
        ("t.format(NaN, Symbol.iterator)", ErrorKind::Type),
        ("t.format(Infinity, 'days')", ErrorKind::Range),
        ("t.format(1, 1n)", ErrorKind::Range),
        ("t.formatToParts(1, 'Days')", ErrorKind::Range),
        ("t.format(1, undefined)", ErrorKind::Range),
        ("F.supportedLocalesOf('en', null)", ErrorKind::Type),
    ] {
        let outcome = eval(source);
        let Err(ExecutionError::Exception(reason)) = outcome else {
            panic!("expected {expected:?} for {source}, got {outcome:?}");
        };
        assert_eq!(
            realm.error_kind(reason).unwrap(),
            Some(expected),
            "{source}"
        );
    }
    for (source, expected) in [
        ("new F([hook])", true),
        ("new F('en', { style: hook })", true),
        ("t.format(hook,hook)", false),
        ("t.formatToParts(NaN,hook)", true),
    ] {
        assert!(
            matches!(eval(source),Err(ExecutionError::Exception(Value::Boolean(value))) if value == expected),
            "{source}"
        );
    }
}

/// Both codecs preserve aliases, typed options and remaining budget.
#[test]
fn snapshot_roundtrip() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        r"
        var f = new Intl.RelativeTimeFormat('en-u-nu-mathbold', {
            style: 'narrow', numeric: 'auto'
        });
        var g = new Intl.RelativeTimeFormat('de-CH-u-nu-thai', {numeric: 'auto'});
        var h = new Intl.RelativeTimeFormat('sh-u-nu-thai');
        var aliases = [f, f.format, g, h];
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        r"
        f === aliases[0] && f.format === aliases[1] &&
            f.resolvedOptions().locale === 'en-u-nu-mathbold' &&
            aliases[1].call(f, -2, 'years') === '𝟐y ago' &&
            f.formatToParts(1, 'days')[0].value === 'tomorrow' &&
            aliases[2] === g && g.resolvedOptions().locale === 'de-u-nu-thai' &&
            aliases[1].call(g, -2, 'days') === 'vorgestern' &&
            g.format(2.5, 'days') === 'in ๒,๕ Tagen' &&
            aliases[3] === h && h.resolvedOptions().locale === 'sr-Latn-u-nu-thai' &&
            aliases[1].call(h, -22, 'months') === 'pre ๒๒ meseca';
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let resumed = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &resumed] {
            assert_eq!(run(realm.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let mut restricted = policy.clone();
        restricted.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let realm = run(Realm::restore(
            &Local,
            &restricted,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(realm.execute(&later)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// Nested conversions use metered guest frames. Exhaustion bypasses
/// catch handlers, and one more permitted frame completes on a small stack.
#[test]
fn nested_callbacks() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r"
            const t = new Intl.RelativeTimeFormat('en');
            let count = 120;
            const x = {valueOf() {
                if (--count) t.format(x, 'day');
                return 1;
            }};
            try { t.format(x, 'day') === 'in 1 day' && count === 0; } catch (e) { false; }
        ";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            for limit in [240, 241] {
                let mut policy = Policy::permissive();
                policy.set(Resource::Frames, Limit::Finite(limit));
                let realm = Realm::new(&Local, &policy);
                let outcome = run(std::pin::pin!(realm.execute(&program)));
                if limit == 240 {
                    assert!(matches!(
                        outcome,
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                    ));
                } else {
                    assert_eq!(outcome.unwrap(), Value::Boolean(true));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Prototype access precedes locale conversion. Results must use the
/// intrinsic brand even when the new target supplies a different prototype.
#[test]
fn prototype_before_locales() {
    let source = r"
        const F = Intl.RelativeTimeFormat;
        const target = F.bind(null);
        const wanted = {};
        let log = '';
        Object.defineProperty(target, 'prototype', { get() {
            log += 'a';
            return wanted;
        }});
        const loc = { toString() { log += 'b'; return 'en'; } };
        const opts = { get style() { log += 'c'; return 'narrow'; } };
        const f = Reflect.construct(F, [[loc],opts], target);
        const text = F.prototype.format.call(f, -2, 'weeks');
        log === 'abc' && Object.getPrototypeOf(f) === wanted && text === '2w ago';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Revoking a proxy during the prototype read still permits an object
/// result. A primitive result requires realm lookup and fails immediately.
#[test]
fn revocable_target() {
    let source = r"
        const F = Intl.RelativeTimeFormat;
        const wanted = {};
        let reads = 0;
        function construct(prototype) {
            const pair = Proxy.revocable(F.bind(null), { get(target, name) {
                if (name !== 'prototype') throw name;
                pair.revoke();
                return prototype;
            }});
            const locales = { get length() { reads++; return 0; } };
            return Reflect.construct(F, [locales], pair.proxy);
        }
        const obj = construct(wanted);
        let rejected = false;
        try { construct(null); } catch (e) { rejected = e instanceof TypeError; }
        rejected && reads === 1 && Object.getPrototypeOf(obj) === wanted &&
            F.prototype.format.call(obj, 2, 'years') === 'in 2 years';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Read locale indices only when present. An inherited options proxy
/// observes the original options object and the effect of earlier reads.
#[test]
fn intercepted_inputs() {
    let source = r"
        let log = '';
        const locales = new Proxy({ length: 2 }, {
            has(t, k) {
                log += '?' + k;
                if (k === '0') return false;
                t[k] = 'en-u-nu-thai';
                return true;
            },
            get(t, k, r) {
                if (r !== locales) throw 1;
                log += '/' + k;
                return t[k];
            }
        });
        const opts = Object.create(new Proxy({}, { get(t, k, r) {
            if (r !== opts) throw 2;
            log += '/' + k;
            if (k === 'style') {
                t.numeric = 'auto';
                return 'narrow';
            }
            return t[k];
        }}));
        const f = new Intl.RelativeTimeFormat(locales, opts);
        log === '/length?0?1/1/localeMatcher/numberingSystem/style/numeric' &&
            f.format(-2, 'weeks') === '๒w ago' && f.format(-1, 'day') === 'yesterday';
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Static filtering preserves complete canonical requests. Construction
/// resolves one available prefix and honors only the selected digit keyword.
#[test]
fn regional_locales() {
    let source = r"
        const F = Intl.RelativeTimeFormat;
        let order = '';
        const locales = [{
            toString() {order += 'a'; return 'pt-pt-u-nu-thai-x-test';}
        }, {toString() {order += 'b'; return 'ja';}}, 'DE-at', 'JA', 'zz'];
        const options = { get localeMatcher() {order += 'c'; return 'lookup';} };
        const list = F.supportedLocalesOf.call(null, locales, options);
        const formatter = new F(locales, options);
        const parts = formatter.formatToParts(-1.25, 'days');
        const override = new F('zh-TW-u-nu-thai', {numberingSystem: 'mathbold'});
        const unknown = new F('ja-u-nu-thai', {numberingSystem: 'foobar'});
        order === 'abcabc' && list.join() === 'pt-PT-u-nu-thai-x-test,ja,de-AT' &&
            formatter.resolvedOptions().locale === 'pt-PT-u-nu-thai' &&
            formatter.format(-1.25, 'day') === 'há ๑,๒๕ dias' &&
            parts.length === 5 && parts[2].type === 'decimal' &&
            parts[2].value === ',' && parts[2].unit === 'day' &&
            !Object.hasOwn(parts[4], 'unit') &&
            override.resolvedOptions().locale === 'zh-TW' &&
            override.format(2, 'days') === '𝟐 天後' &&
            unknown.resolvedOptions().locale === 'ja-u-nu-thai' &&
            unknown.format(-2, 'days') === '๒ 日前';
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

/// A throwing prototype getter skips locale reads. A primitive result must
/// pay for following bound targets even when a restored constructor is used.
#[test]
fn metered_constructor_realm() {
    let policy = Policy::permissive();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        r"
        var F = Intl.RelativeTimeFormat, target = F;
        for (let i = 0; i < 96; ++i) target = target.bind(null);
        var saved = new F('en'), prototype = Object.getPrototypeOf(saved);
        var result, trace = 1, choices = [prototype, null, false];
        Object.defineProperty(target, 'prototype', {get() {
            trace *= 2;
            if (result === false) throw trace;
            return result;
        }});
        var locales = {0: 'en', get length() { ++trace; return 1; }};
        function make(index) {
            result = choices[index];
            try {
                const f = Reflect.construct(F, [locales], target);
                const earlier = saved.format(-0, 'days');
                return trace === 3 && Object.getPrototypeOf(f) === prototype &&
                    saved.resolvedOptions().numeric === 'always' &&
                    earlier === f.format(-0, 'day') &&
                    earlier !== f.format(0, 'day');
            } catch (e) { return e; }
        }
    ",
    );
    let direct = script("make(0)");
    let fallback = script("make(1)");
    let abrupt = script("make(2)");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut saved).unwrap();
        let restore = |limit| {
            let mut limits = policy.clone();
            limits.set(Resource::Fuel, limit);
            run(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap()
        };
        let measure = |realm: &Realm<'_, Local>, program, expected| {
            assert_eq!(run(realm.execute(program)).unwrap(), expected);
            let end = realm.snapshot(&mut Output::new(encoding)).unwrap();
            end.budget().used(Resource::Fuel)
        };
        let early = measure(&realm, &abrupt, Value::Number(2.0));
        let supplied = measure(&restore(Limit::Unlimited), &direct, Value::Boolean(true));
        let walked = measure(&restore(Limit::Unlimited), &fallback, Value::Boolean(true));
        assert!(early < supplied && supplied < walked);
        for (program, cap, expected) in [
            (&abrupt, early, Value::Number(2.0)),
            (&direct, supplied, Value::Boolean(true)),
            (&fallback, walked, Value::Boolean(true)),
        ] {
            assert_eq!(
                measure(&restore(Limit::Finite(cap)), program, expected),
                cap
            );
        }
        for cap in [early, supplied, walked - 1] {
            assert!(matches!(
                run(restore(Limit::Finite(cap)).execute(&fallback)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }
    }
}
