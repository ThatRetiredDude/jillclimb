//! Date formatters through guest calls and snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    Atom, Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource,
    SnapshotError, SnapshotReader, SnapshotWriter, Value, compile,
};
use jillclimb_host::{Local, run};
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
    exercise(include_str!("cases/constructor_getters.js"));
}

/// A revoked proxy can supply an object prototype. If its trap throws or
/// realm fallback fails, neither the locales nor the options are observed.
#[test]
fn intercepted_constructor() {
    exercise(include_str!("cases/intercepted_constructor.js"));
}

/// `TimeClip` follows both conversions, but missing arguments and
/// non-numeric primitive types abort before converting the second value.
#[test]
fn range_order() {
    exercise(include_str!("cases/range_order.js"));
}

/// A coercion yielding undefined remains a supplied option, even if
/// a different option makes the invalid setting redundant.
#[test]
fn option_order() {
    exercise(include_str!("cases/option_order.js"));
}

/// Both encodings preserve aliases, zone transitions and the guest date.
/// No cached function carries authority to obtain the current time.
#[test]
fn restore_date_and_formatter() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        include_str!("cases/restore_date_and_formatter.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        include_str!("cases/restore_date_and_formatter_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let clock = run(compile(
        &Local,
        include_str!("cases/restore_date_and_formatter_3.js"),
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
            let source = include_str!("cases/bounded_stack.js");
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
    exercise(include_str!("cases/leap_months.js"));
}

/// Compare range endpoints in the selected local calendar. A change of
/// era inside a single Gregorian year still changes the displayed year.
#[test]
fn calendar_ranges() {
    exercise(include_str!("cases/calendar_ranges.js"));
}

/// Restored formatters preserve complete Unicode extensions and bound
/// links. Calendar aliases are valid inputs but invalid snapshot tokens.
#[test]
fn restore_calendars() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        include_str!("cases/restore_calendars.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        include_str!("cases/restore_calendars_2.js"),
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
        let locale = string(include_str!("cases/restored_locale_reference.js"));
        let mismatches = [
            "'de'",
            "'de-AT-u'",
            "'de-AT-u-hc-h2'",
            "'de-AT-u-hc-h11'",
            "'de-AT-u-hc-h23-hc-h23'",
            "'de-AT-u-nu-latn-hc-h23'",
        ]
        .map(string);
        let check = program(include_str!("cases/restored_locale_reference_2.js"));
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
    exercise(include_str!("cases/recorded_lunar_new_year.js"));
}

/// With no intervening minute, appending a labelled second keeps the
/// standalone hour unit and localizes any fractional digits separately.
#[test]
fn labelled_second_after_hour() {
    exercise(include_str!("cases/labelled_second_after_hour.js"));
}

/// Filtering and construction agree on canonical prefixes. All list
/// entries are read before any option, even after a regional match.
#[test]
fn regional_selection() {
    exercise(include_str!("cases/regional_selection.js"));
}

/// A standalone hour can have a locale-specific suffix. Long date and short
/// time styles use a connector without merging the year and hour parts.
#[test]
fn regional_clock_literals() {
    exercise(include_str!("cases/regional_clock_literals.js"));
}

/// A Japanese short weekday is enclosed only alongside other date fields.
/// The late-night period spans midnight, while noon matches an exact time.
#[test]
fn japanese_weekday_and_day_period() {
    exercise(include_str!("cases/japanese_weekday_and_day_period.js"));
}

/// The formatter, Date and Temporal share localized date patterns.
/// Parts retain month and cyclic-year boundaries, including literal units.
#[test]
fn regional_fields() {
    exercise(include_str!("cases/regional_fields.js"));
}
