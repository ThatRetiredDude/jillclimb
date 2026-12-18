//! Typed index operands with observable conversions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// Brand and bounds failures precede callbacks, proxy traps, species reads
/// and argument coercion. A tracking view at the buffer end is still valid.
#[test]
fn receiver_checks_precede_guest_effects() {
    cases(&[include_str!(
        "cases/receiver_checks_precede_guest_effects.js"
    )]);
}

/// Searches preserve the original length. After coercion removes an
/// element, includes compares undefined and the index methods skip it.
#[test]
fn missing_positions() {
    cases(&[
        include_str!("cases/missing_positions.js"),
        include_str!("cases/missing_positions_2.js"),
        include_str!("cases/missing_positions_3.js"),
        include_str!("cases/missing_positions_4.js"),
        include_str!("cases/missing_positions_5.js"),
    ]);
}

/// Index coercion precedes value coercion. Bounds are checked afterward
/// and the new view retains its original size when the source changes size.
#[test]
fn replacement() {
    cases(&[
        include_str!("cases/replacement.js"),
        include_str!("cases/replacement_2.js"),
        include_str!("cases/replacement_3.js"),
        include_str!("cases/replacement_4.js"),
        include_str!("cases/replacement_5.js"),
        include_str!("cases/replacement_6.js"),
        include_str!("cases/replacement_7.js"),
        include_str!("cases/replacement_8.js"),
        include_str!("cases/replacement_9.js"),
        include_str!("cases/replacement_10.js"),
    ]);
}

/// Invalid receivers fail before any index conversion. Regrowing a
/// fixed-length view makes its original indices usable again.
#[test]
fn validate_before_conversion() {
    cases(&[include_str!("cases/validate_before_conversion.js")]);
}

/// An index must convert to `Number` even on a `BigInt` view. Failure
/// prevents value conversion and preserves the original element.
#[test]
fn invalid_bigint_index() {
    cases(&[include_str!("cases/invalid_bigint_index.js")]);
}

/// Nested index conversions keep their captured lengths. Search
/// compares the original needle without invoking its coercion hooks.
#[test]
fn nested_search() {
    cases(&[include_str!("cases/nested_search.js")]);
}

/// After either restore, the budget for a first-element match still
/// stops a resumed full scan outside the guest catch and retires the realm.
#[test]
fn restored_search_fuel() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = |source: &str| {
            run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap()
        };
        let setup = code(include_str!("cases/restored_search_fuel.js"));
        let hit = code(include_str!("cases/restored_search_fuel_2.js"));
        let miss = code(include_str!("cases/restored_search_fuel_3.js"));
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let saved = [Encoding::Fixed, Encoding::Varint].map(|encoding| {
            let mut bytes = Output::new(encoding);
            let checkpoint = live.snapshot(&mut bytes).unwrap();
            (bytes, checkpoint)
        });
        assert_eq!(run(live.execute(&hit)).unwrap(), Value::Boolean(true));
        let after = live.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        let mut limited = policy.clone();
        limited.set(
            Resource::Fuel,
            Limit::Finite(after.budget().used(Resource::Fuel)),
        );
        for (bytes, checkpoint) in saved {
            let restore = |ceiling: &Policy| {
                run(Realm::restore(
                    &Local,
                    ceiling,
                    &checkpoint,
                    &mut bytes.input(),
                ))
                .unwrap()
            };
            assert_eq!(
                run(restore(&policy).execute(&miss)).unwrap(),
                Value::Boolean(false)
            );
            assert_eq!(
                run(restore(&limited).execute(&hit)).unwrap(),
                Value::Boolean(true)
            );
            let realm = restore(&limited);
            assert!(jillclimb_host::poll(realm.execute(&miss)).is_pending());
            assert!(matches!(
                run(realm.execute(&hit)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
    }
}
