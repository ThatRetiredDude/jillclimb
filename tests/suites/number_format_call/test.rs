//! Plural selection through the public compiler, realm and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn expect_true(source: &str) {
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

/// The service-specific options precede the shared digit options.
/// Inactive fraction bounds are read without converting their values.
#[test]
fn option_and_conversion_order() {
    expect_true(
        r"
        var order = '';
        var options = {};
        function watch(name, marker, value) {
            Object.defineProperty(options, name, {get: function() {
                order += marker;
                return value;
            }});
        }
        function number(marker, value) {
            return { valueOf: function() { order += marker; return value; } };
        }
        watch('localeMatcher', 'a', 'lookup');
        watch('type', 'b', {toString: function() {order += 'B'; return 'ordinal';}});
        watch('notation', 'c', 'compact');
        watch('compactDisplay', 'd', 'long');
        watch('minimumIntegerDigits', 'e', number('E', 3));
        watch('minimumFractionDigits', 'f', number('F', -1));
        watch('maximumFractionDigits', 'g', number('G', 900));
        watch('minimumSignificantDigits', 'h', number('H', 2));
        watch('maximumSignificantDigits', 'i', number('I', 3));
        watch('roundingIncrement', 'j', number('J', 1));
        watch('roundingMode', 'k', 'floor');
        watch('roundingPriority', 'l', 'auto');
        watch('trailingZeroDisplay', 'm', 'auto');
        watch('numberingSystem', 'X', 'arab');
        watch('style', 'Y', 'percent');
        var pr = new Intl.PluralRules('en-u-nu-arab', options);
        var o = pr.resolvedOptions();
        order === 'abBcdeEfghijJklmHI' && o.locale === 'en' && o.type === 'ordinal' &&
            o.notation === 'compact' && o.compactDisplay === 'long' &&
            o.minimumIntegerDigits === 3 && o.minimumSignificantDigits === 2 &&
            o.minimumFractionDigits === undefined && o.roundingMode === 'floor' &&
            pr.select('2') === 'two' && pr.select(1234) === 'other';
    ",
    );
}

/// Reading a proxy newTarget's prototype precedes every option.
/// Revocation only prevents fallback for a non-object trap result.
#[test]
fn constructor_prototypes() {
    expect_true(
        r"
        function target() {}
        function check(ctor, key) {
            var marker = Object.create(ctor.prototype);
            var events = '';
            var options = {};
            Object.defineProperty(options, key, {get: function() {
                events += 'o';
            }});
            function create(result, revoke) {
                var pair = Proxy.revocable(target, {
                    get(obj, name, receiver) {
                        if (obj !== target || name !== 'prototype' || receiver !== pair.proxy)
                            throw false;
                        events += 'p';
                        if (revoke) pair.revoke();
                        return result;
                    }
                });
                return Reflect.construct(ctor, ['en', options], pair.proxy);
            }
            var own = create(marker, true);
            var standard = create(null, false);
            try { create(null, true); return false; }
            catch (e) { if (!(e instanceof TypeError)) return false; }
            return events === 'popop' && Object.getPrototypeOf(own) === marker &&
                Object.getPrototypeOf(standard) === ctor.prototype &&
                own.resolvedOptions().locale === 'en';
        }
        check(Intl.NumberFormat, 'style') && check(Intl.PluralRules, 'type');
    ",
    );
}

/// Cardinal and ordinal selection keep visible zeros and signed
/// rounding. Ranges compare the formatted magnitudes of both endpoints.
#[test]
fn exact_inputs() {
    expect_true(
        r"
        var card = new Intl.PluralRules('en');
        var ordinal = new Intl.PluralRules('en', {type: 'ordinal'});
        var ceil = new Intl.PluralRules('en', {
            maximumFractionDigits: 0, roundingMode: 'ceil'
        });
        var fixed = new Intl.PluralRules('en', {minimumFractionDigits: 2});
        var stripped = new Intl.PluralRules('en', {
            minimumFractionDigits: 2, trailingZeroDisplay: 'stripIfInteger'
        });
        var large = 10n ** 520n + 22n;
        card.select('1.00000') === 'one' && card.select() === 'other' &&
            card.select(Infinity) === 'other' && card.select(-1n) === 'one' &&
            card.selectRange(-1, 1) === 'one' &&
            card.selectRange(1, 1.0002) === 'one' &&
            fixed.select(1) === 'other' && stripped.select(1) === 'one' &&
            ceil.select('-1.999') === 'one' && ceil.select('1.001') === 'other' &&
            ordinal.select('9007199254740993') === 'few' &&
            ordinal.select(large) === 'two' && ordinal.select(large - 10n) === 'other' &&
            ordinal.selectRange(large, -large) === 'two' &&
            ordinal.selectRange(large, 2) === 'other';
    ",
    );
}

/// Reflection creates a fresh ordered record and category array.
/// Unsupported locale fallback cannot retain irrelevant Unicode keys.
#[test]
fn reflection() {
    expect_true(
        r"
        var rules = new Intl.PluralRules(['qaa', 'en-u-ca-japanese'], {type: 'ordinal'});
        var first = rules.resolvedOptions();
        var second = rules.resolvedOptions();
        first.pluralCategories[0] = 'wrong';
        var supported = Intl.PluralRules.supportedLocalesOf(['en-us', 'fr', 'en-US']);
        function same(list, expected) {
            if (!Array.isArray(list) || list.length !== expected.length) return false;
            for (var i = 0; i < list.length; i++) {
                if (list[i] !== expected[i]) return false;
            }
            return true;
        }
        first !== second && second.locale === 'en' && second.notation === 'standard' &&
            same(second.pluralCategories, ['one', 'two', 'few', 'other']) &&
            same((new Intl.PluralRules()).resolvedOptions().pluralCategories, ['one', 'other']) &&
            same(Object.keys(second), ['locale', 'type', 'notation', 'minimumIntegerDigits',
                'minimumFractionDigits', 'maximumFractionDigits', 'pluralCategories',
                'roundingIncrement', 'roundingMode', 'roundingPriority', 'trailingZeroDisplay']) &&
            same(supported, ['en-US', 'fr']);
    ",
    );
}

/// Rounded digits, visible zeros and compact scale participate in
/// locale-specific rules. Integer residues must survive beyond binary64.
#[test]
fn regional_categories() {
    expect_true(
        r"
        var P = Intl.PluralRules;
        var ru = new P('ru-RU');
        var large = 10n ** 520n;
        var pt = new P(['qaa', 'PT-pt-u-nu-arab', 'pt']);
        var arabic = new P('ar');
        var ordinal = new P('cy', {type:'ordinal'});
        var precise = new P('is', {maximumFractionDigits: 60, minimumFractionDigits: 60});
        var compact = new P('fr', {notation: 'compact', maximumFractionDigits: 3});
        var alias = new P('iw');
        var names = arabic.resolvedOptions().pluralCategories;
        ru.resolvedOptions().locale === 'ru' && ru.select(large + 21n) === 'one' &&
            ru.select(large + 24n) === 'few' && ru.select(large + 14n) === 'many' &&
            new P('ru', {minimumFractionDigits: 1}).select(1) === 'other' &&
            pt.resolvedOptions().locale === 'pt-PT' && pt.select(0) === 'other' &&
            new P('pt-BR').select(0) === 'one' && new P('ja').select(1) === 'other' &&
            names.join('-') === 'zero-one-two-few-many-other' &&
            arabic.select(0) === 'zero' && arabic.select('99.0001') === 'many' &&
            ordinal.select(8) === 'zero' && alias.resolvedOptions().locale === 'he' &&
            precise.select('0.1000000000000000000000000000000000021') === 'one' &&
            compact.select('1100000') === 'many' && new P('fr').select('1100000') === 'other';
        ",
    );
}

/// In CLDR 49, French standard cardinals distinguish 1 from integral
/// multiples of a million even when the coefficient has 18 trailing zeros.
#[test]
fn french_large_million_multiple() {
    expect_true(
        r"
        var fr = new Intl.PluralRules('fr');
        var padded = new Intl.PluralRules('fr', {minimumFractionDigits: 1});
        fr.select(1) === 'one' && fr.select(1e6) === 'many' &&
            fr.select(1e18) === 'many' && fr.select(-1e18) === 'many' &&
            fr.select(1e18 - 128) === 'other' && fr.select(1e18 + 128) === 'other' &&
            padded.select(1e18) === 'other';
        ",
    );
}

/// A range may differ from both endpoints, unless rounding gives the
/// same unsigned decimal string. Canonical filtering preserves extensions.
#[test]
fn regional_ranges() {
    expect_true(
        r"
        var P = Intl.PluralRules, sl = new P('sl');
        var supports = P.supportedLocalesOf(['qaa', 'sh', 'pt-pt-u-nu-arab', 'PT-PT-u-nu-arab']);
        sl.select(1) === 'one' && sl.select(101) === 'one' &&
            sl.selectRange(1, 101) === 'few' && sl.selectRange(-1, 1.00001) === 'one' &&
            new P('de').selectRange(0, 1) === 'one' &&
            new P('en').selectRange(0, 1) === 'other' &&
            supports.join(',') === 'sr-Latn,pt-PT-u-nu-arab';
        ",
    );
}

/// Brand and presence checks precede conversion. The second conversion
/// occurs after a NaN but cannot run after the first throws.
#[test]
fn abrupt_completions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    eval(
        r"
        var pr = new Intl.PluralRules();
        var log = '';
        var first = {};
        first[Symbol.toPrimitive] = function(hint) { log += hint; return NaN; };
        var second = { valueOf: function() { log += 'end'; return 1; } };
        var thrown = { valueOf: function() { throw true; } };
        var invalid = {};
        Object.defineProperty(invalid, 'type', {get: function() { throw true; }});
    ",
    )
    .unwrap();
    for (source, kind, log) in [
        ("Intl.PluralRules('en', invalid)", ErrorKind::Type, ""),
        (
            "new Intl.PluralRules(['en','bad_tag'], invalid)",
            ErrorKind::Range,
            "",
        ),
        (
            "new Intl.PluralRules('en', {type:'wrong'})",
            ErrorKind::Range,
            "",
        ),
        (
            "new Intl.PluralRules('en', {compactDisplay:'bad'})",
            ErrorKind::Range,
            "",
        ),
        (
            "pr.select.call(Intl.NumberFormat(), first)",
            ErrorKind::Type,
            "",
        ),
        (
            "Intl.PluralRules.prototype.resolvedOptions()",
            ErrorKind::Type,
            "",
        ),
        ("pr.selectRange(first, undefined)", ErrorKind::Type, ""),
        (
            "pr.selectRange(Symbol.iterator, second)",
            ErrorKind::Type,
            "",
        ),
        (
            "pr.selectRange(first, second)",
            ErrorKind::Range,
            "numberend",
        ),
    ] {
        eval("log = ''").unwrap();
        let result = eval(source);
        let Err(ExecutionError::Exception(value)) = result else {
            panic!("{source} returned {result:?}");
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind), "{source}");
        assert_eq!(
            eval(&format!("log === '{log}'")).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
    for source in [
        "new Intl.PluralRules('en', invalid)",
        "pr.select(thrown)",
        "pr.selectRange(first, thrown)",
    ] {
        assert!(matches!(
            eval(source),
            Err(ExecutionError::Exception(Value::Boolean(true)))
        ));
    }
}

/// Restoring either encoding preserves an alias, signed rounding,
/// and exactly the cumulative fuel of uninterrupted execution.
#[test]
fn snapshot_selection() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        r"
            var formatter = new Intl.PluralRules('en', {
                type: 'ordinal', minimumIntegerDigits: 3,
                minimumFractionDigits: 2, maximumFractionDigits: 2,
                roundingIncrement: 25, roundingMode: 'floor'
            });
            var holder = {p: formatter, large: 10000000000000000000000000000000023n};
            var regional = new Intl.PluralRules('pt-PT-u-nu-arab');
            holder.regional = regional;
            holder.percent = new Intl.NumberFormat('tr', {style: 'percent'});
            holder.currency = new Intl.NumberFormat('ar-SS', {style: 'currency', currency: 'SSP'});
            holder.bound = holder.currency.format;
            holder.years = new Intl.RelativeTimeFormat('ar-u-nu-arab');
            holder.duration = new Intl.DurationFormat('ar-SS', {style: 'long'});
            holder.list = new Intl.ListFormat('tr-TR');
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        r"
            var rules = holder.p;
            holder.regional === regional && regional.resolvedOptions().locale === 'pt-PT' &&
                holder.percent.resolvedOptions().locale === 'tr' &&
                holder.percent.format('-0') === '-%0' &&
                holder.currency.resolvedOptions().locale === 'ar-SS' &&
                holder.currency.format === holder.bound &&
                holder.bound(-2n) === '\u061c-\u200f٢٫٠٠\u00a0£' &&
                holder.years.format(3,'years') === 'خلال ٣ سنوات' &&
                holder.duration.format({ hours: 3 }) === '٣ ساعات' &&
                holder.list.format(['X','Y']) === 'X ve Y' &&
                regional.select(0) === 'other' && regional.select(1000000) === 'many' &&
                rules === formatter && rules.resolvedOptions().roundingIncrement === 25 &&
                rules.select(holder.large) === 'few' &&
                rules.selectRange('-1.99', '2.24') === 'two' &&
                rules.selectRange('1.99', '2.24') === 'other';
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let saved = live.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut output.input())).unwrap();
        for instance in [&live, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let a = live.snapshot(&mut Output::new(encoding)).unwrap();
        let b = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            a.budget().used(Resource::Fuel),
            b.budget().used(Resource::Fuel)
        );

        let mut strict = Policy::permissive();
        strict.set(
            Resource::Fuel,
            Limit::Finite(saved.budget().used(Resource::Fuel)),
        );
        let limited = run(Realm::restore(&Local, &strict, &saved, &mut output.input())).unwrap();
        assert!(jillclimb_host::poll(limited.execute(&later)).is_pending());
    }
}

/// Recursive coercion occupies metered guest frames on a small
/// native stack. The guest cannot catch a failure at the frame limit.
#[test]
fn nested_plural_arguments() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r"
            var rules = new Intl.PluralRules('en', {type: 'ordinal'});
            var left = 120;
            var x = {valueOf() {
                if (--left === 0) return 10n ** 40n + 1n;
                return rules.select(x) === 'one' ? 1 : 0;
            }};
            try { rules.select(x) === 'one' } catch (e) { false }
        ";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(240));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
            policy.set(Resource::Frames, Limit::Finite(241));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Half-even applies to the increment grid. Exact decimal tails on
/// either side of a midpoint must survive formatting and plural selection.
#[test]
fn decimal_tails_near_increment_ties() {
    expect_true(
        r"
        const options = {type: 'ordinal', roundingMode: 'halfEven', roundingIncrement: 2,
            minimumFractionDigits: 0, maximumFractionDigits: 0};
        const nf = new Intl.NumberFormat('en', options);
        const pr = new Intl.PluralRules('en', options);
        const above = '1.' + '0'.repeat(800) + '1';
        const below = '2.' + '9'.repeat(33);
        nf.format('1') === '0' && nf.format('3') === '4' &&
            nf.format(above) === '2' && nf.format(below) === '2' &&
            nf.format('-' + below) === '-2' &&
            pr.select(above) === 'two' && pr.selectRange(below, 2n) === 'two';
        ",
    );
}
