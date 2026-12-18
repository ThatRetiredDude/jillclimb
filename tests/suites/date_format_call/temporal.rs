//! Temporal locale calls and date formatter operands through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_temporal_test::check;

/// Plain wall time is preserved across skipped days and clock changes.
/// Instants are floor-rounded to milliseconds before applying the zone.
#[test]
fn wall_and_instant() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/wall_and_instant.js"));
}

/// Only fields relevant to the operand survive. Date/time styles exclude
/// incompatible plain brands, and partial dates require an exact calendar.
#[test]
fn components_and_styles() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        include_str!("temporal_cases/components_and_styles.js"),
    );
}

/// Branded operands bypass public properties and primitive conversion.
/// Durations and imitations of a Temporal prototype take the numeric path.
#[test]
fn brands() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/brands.js"));
}

/// Both conversions precede the type and calendar checks. A calendar
/// mismatch on the first endpoint takes precedence over field selection.
#[test]
fn range_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/range_order.js"));
}

/// A zone override fails before string conversion or later getters.
/// Calendar mismatch checks follow the entire locale and option sequence.
#[test]
fn zoned_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/zoned_options.js"));
}

/// Plain date and partial-date reference days can lie outside `TimeClip`.
/// A fraction after the lower excluded midnight remains representable.
#[test]
fn boundaries() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/boundaries.js"));
}

/// Restoring either encoding preserves explicit components, omitted
/// defaults, bound function identity, Temporal slots and spent fuel.
#[test]
fn snapshot() {
    let policy = Policy::default();
    let source = include_str!("temporal_cases/snapshot.js");
    let next = run(compile(
        &Local,
        include_str!("temporal_cases/snapshot_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, source);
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
    }
}

/// Nested zoned option getters consume metered guest frames, with
/// uncatchable exhaustion in either preset on a small native stack.
#[test]
fn nested_getters() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("temporal_cases/nested_getters.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let realm = Realm::new(&Local, &Policy::permissive());
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(5));
                let limited = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Integer seconds accompany a minute and fraction. An hour with only
/// a second uses a distinct label, including in both sets of range parts.
#[test]
fn nonadjacent_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("temporal_cases/nonadjacent_fields.js"));
}
