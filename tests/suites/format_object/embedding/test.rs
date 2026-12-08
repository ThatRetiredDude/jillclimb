//! Intl formatters through the public compiler, realm and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource,
    Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Compiled code survives its source and uses independent formatter
/// caches in each realm. Exact string inputs retain digits beyond 2^53.
#[test]
fn isolated_formatters() {
    let source = String::from(
        r"
        const money = Intl.NumberFormat('en', { style: 'currency', currency: 'uSD' });
        const other = new Intl.NumberFormat('en');
        const show = money.format;
        const parts = money.formatToParts('123.1');
        const range = other.formatRangeToParts(2, 3);
        show === money.format && show !== other.format &&
            show('9007199254740993.250') === '$9,007,199,254,740,993.25' &&
            money.resolvedOptions().currency === 'USD' &&
            parts[0].type === 'currency' && parts[1].value === '123' &&
            parts[3].value === '10' && range[0].source === 'startRange' &&
            range[1].source === 'shared' && range[2].source === 'endRange' &&
            other.formatRange(0.99999, 1.00001) === '~1' &&
            (0.255).toLocaleString('en', {style: 'percent'}) === '26%';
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

/// Restore preserves bound-function aliases, supplementary digits and
/// the spent budget under both embedder-selected encodings.
#[test]
fn restored_bound_function() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        r"
        var fmt = new Intl.NumberFormat('EN-us-u-nu-mathbold', {
            minimumFractionDigits: 2, maximumFractionDigits: 2, roundingMode: 'halfEven'
        });
        var display = fmt.format;
        var date = Intl.DateTimeFormat('en', {timeZone: 'UTC'});
        var saved = {f: display, g: date.format, x: Object(12345n)};
        var regional = new Intl.NumberFormat('EN-in-u-nu-mathbold');
        saved.regional = regional.format;
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        r"
        display === saved.f && display === fmt.format &&
            saved.g !== display && saved.g === date.format && saved.g(0) === '1/1/1970' &&
            fmt.resolvedOptions().locale === 'en-US-u-nu-mathbold' &&
            regional.resolvedOptions().locale === 'en-IN-u-nu-mathbold' &&
            saved.regional === regional.format && saved.regional(1234567n) === '𝟏𝟐,𝟑𝟒,𝟓𝟔𝟕' &&
            saved.f(saved.x) === '𝟏𝟐,𝟑𝟒𝟓.𝟎𝟎' &&
            saved.f('1234.325') === '𝟏,𝟐𝟑𝟒.𝟑𝟐';
    ",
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
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
        let original = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );

        let mut restricted = Policy::permissive();
        restricted.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &restricted,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&later)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// A restored formatter pays for both units of each supplementary digit.
/// Exhausting fuel during a guest try block bypasses its catch handler.
#[test]
fn supplementary_digits_cost_fuel() {
    let policy = Policy::permissive();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        r"
        var options = {minimumFractionDigits: 100};
        var show = [new Intl.NumberFormat('en', options).format,
                    new Intl.NumberFormat('en-u-nu-mathbold', options).format];
    ",
    );
    let ascii = script("try { show[0](1); } catch (e) { 'caught'; }");
    let wide = script("try { show[1](1); } catch (e) { 'caught'; }");
    let expected = format!("𝟏.{}", "𝟎".repeat(100));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let start = realm.snapshot(&mut saved).unwrap();
        let restore = |limit| {
            let mut limits = Policy::permissive();
            limits.set(Resource::Fuel, limit);
            run(Realm::restore(&Local, &limits, &start, &mut saved.input())).unwrap()
        };
        let measure = |realm: &Realm<'_, Local>, program, text: &str| {
            let Value::String(id) = run(realm.execute(program)).unwrap() else {
                panic!("expected a localized string")
            };
            realm
                .with_string(id, |units| {
                    assert!(units.iter().copied().eq(text.encode_utf16()));
                })
                .unwrap();
            realm
                .snapshot(&mut Output::new(encoding))
                .unwrap()
                .budget()
                .used(Resource::Fuel)
        };
        let narrow = measure(&realm, &ascii, &format!("1.{}", "0".repeat(100)));
        let total = measure(&restore(Limit::Unlimited), &wide, &expected);
        assert!(total >= narrow + 101);
        assert_eq!(
            measure(&restore(Limit::Finite(total)), &wide, &expected),
            total
        );
        for cap in [narrow, total - 1] {
            assert!(matches!(
                run(restore(Limit::Finite(cap)).execute(&wide)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }
    }
}

/// Brand and input checks raise typed guest errors, in the order the
/// locale, option and range algorithms require.
#[test]
fn guest_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        ("Intl.NumberFormat.prototype.format", ErrorKind::Type),
        (
            "Intl.NumberFormat.prototype.formatToParts(1)",
            ErrorKind::Type,
        ),
        (
            "Intl.NumberFormat(['en','bad_tag'], null)",
            ErrorKind::Range,
        ),
        ("Intl.NumberFormat('en', {style:'unit'})", ErrorKind::Type),
        (
            "Intl.NumberFormat('en', { roundingIncrement: 3 })",
            ErrorKind::Range,
        ),
        ("Intl.NumberFormat().formatRange(NaN, 2)", ErrorKind::Range),
        ("Intl.NumberFormat().formatRange(NaN)", ErrorKind::Type),
        (
            "Intl.NumberFormat().format(Symbol.iterator)",
            ErrorKind::Type,
        ),
        ("Intl.DateTimeFormat.prototype.format", ErrorKind::Type),
        ("Intl.DateTimeFormat().format(NaN)", ErrorKind::Range),
        ("Intl.DateTimeFormat().formatRange(0)", ErrorKind::Type),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let outcome = run(realm.execute(&program));
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("expected {kind:?} for {source}, observed {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
    }
}

/// Omitting the date cannot reveal a host clock without a capability,
/// including when execution quotas are disabled.
#[test]
fn no_ambient_clock() {
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(
            &Local,
            "new Intl.DateTimeFormat().format()",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// Range calls validate presence before conversion. A Symbol stops at
/// its endpoint, but checking for `NaN` waits until both conversions finish.
#[test]
fn range_conversion_order() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    let source = r"
        var fmt = Intl.NumberFormat('en', {useGrouping: false});
        var log = '';
        var start = {};
        start[Symbol.toPrimitive] = function(hint) {
            log = log + hint;
            return '9007199254740993';
        };
        var end = {valueOf: function() { log = log + 'end'; return 2; }};
        var result = fmt.formatRange(start, end);
        log === 'numberend' && result === '9007199254740993–2' &&
            fmt.format(start) === '9007199254740993';
    ";
    assert_eq!(evaluate(source).unwrap(), Value::Boolean(true));
    for (source, kind, log) in [
        ("fmt.formatRange(start)", ErrorKind::Type, ""),
        ("fmt.formatRange(Symbol.iterator, end)", ErrorKind::Type, ""),
        ("fmt.formatRange(NaN, end)", ErrorKind::Range, "end"),
        (
            "fmt.formatRangeToParts({valueOf: function() { return undefined; }}, end)",
            ErrorKind::Range,
            "end",
        ),
    ] {
        evaluate("log = ''").unwrap();
        let outcome = evaluate(source);
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("{source} {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
        assert_eq!(
            evaluate(&format!("log === '{log}'")).unwrap(),
            Value::Boolean(true)
        );
    }
    let thrown = evaluate("fmt.formatToParts({valueOf: function() { throw true; }})");
    assert!(matches!(
        thrown,
        Err(ExecutionError::Exception(Value::Boolean(true)))
    ));
}

/// A large localized range and nested formatting callbacks fit the
/// public VM's bounded native stack.
#[test]
fn native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r"
                var fmt = Intl.NumberFormat('en-u-nu-mathbold', {
                    minimumFractionDigits: 100, style: 'percent', useGrouping: false
                });
                var inner = Intl.NumberFormat().format;
                var depth = 0;
                var item = {valueOf: function() {
                    depth = depth + 1;
                    if (depth < 350) return inner(item);
                    return 1;
                }};
                var range = fmt.formatRange('1e308', '1.5e308');
                range.length === 1651 &&
                    range === fmt.format('1e308') + ' – ' + fmt.format('1.5e308') &&
                    inner(item) === '1' && depth === 350;
            ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Every formatter creates a fresh record with locale first. Defining that
/// writable data property must bypass an inherited setter.
#[test]
fn resolved_options_are_own_data() {
    let source = r"
        const formatters = [
            new Intl.Collator('en'),
            new Intl.DateTimeFormat('en', {timeZone: 'UTC'}),
            new Intl.DisplayNames('en', {type: 'language'}),
            new Intl.DurationFormat('en'),
            new Intl.ListFormat('en'),
            new Intl.NumberFormat('en'),
            new Intl.RelativeTimeFormat('en')
        ];
        Object.defineProperty(Object.prototype, 'locale', {set() { throw 1; }});
        formatters.every(f => {
            const a = f.resolvedOptions();
            const d = Object.getOwnPropertyDescriptor(a, 'locale');
            a.locale = 'changed';
            const b = f.resolvedOptions();
            return Object.getPrototypeOf(a) === Object.prototype &&
                Object.keys(a)[0] === 'locale' && d.value === 'en' &&
                d.writable && d.enumerable && d.configurable &&
                a !== b && b.locale === 'en';
        });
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
