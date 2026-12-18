//! Duration formatting through the public compiler, execution and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_temporal_test::check;

/// Numeric fields share a sign and preserve exact unbalanced subseconds.
/// Parts mark the owning unit and leave inter-unit separators unmarked.
#[test]
fn text_and_parts() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/text_and_parts.js"),
        include_str!("cases/text_and_parts_2.js"),
        include_str!("cases/text_and_parts_3.js"),
        include_str!("cases/text_and_parts_4.js"),
        include_str!("cases/text_and_parts_5.js"),
        include_str!("cases/text_and_parts_6.js"),
        include_str!("cases/text_and_parts_7.js"),
    ] {
        check(&realm, script);
    }
}

/// All three entry points use the first available canonical locale.
/// One digital clock occupies one list position and keeps its inner zero.
#[test]
fn locale_and_clock() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/locale_and_clock.js"));
}

/// When zero hours and minutes are omitted, the first numeric field
/// joins the label list normally. Fractional values remain exact.
#[test]
fn omitted_clock_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/omitted_clock_fields.js"));
}

/// Adjacent list elements have no literal. Regional grouping and
/// fractional digits come from the same profiles as `NumberFormat`.
#[test]
fn regional_parts() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/regional_parts.js"));
}

/// Persian digits use the same mark for the clock and decimal point.
/// The clock literals have no unit, while the decimal belongs to seconds.
#[test]
fn clock_separator() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/clock_separator.js"));
}

/// Resolved fields are fresh and ordered. Branded durations and their
/// locale method consult internal slots and the original constructor.
#[test]
fn brands_and_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/brands_and_options.js"));
    check(&realm, include_str!("cases/brands_and_options_2.js"));
}

/// A custom constructor supplies the result prototype. Omitted options
/// ignore Object.prototype, while explicit objects inherit getters.
#[test]
fn prototype_and_defaults() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/prototype_and_defaults.js"));
}

/// Locale selection, each option getter and primitive conversion finish
/// before the next read. Duration field reads use Temporal's own order.
#[test]
fn read_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/read_order.js"));
}

/// A proxy newTarget is read before the locale list. A non-object
/// prototype requires checking that the target's realm still exists.
#[test]
fn proxy_target() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/proxy_target.js"),
        include_str!("cases/proxy_target_2.js"),
        include_str!("cases/proxy_target_3.js"),
    ] {
        check(&realm, script);
    }
}

/// Every property is read through the original receiver in table or
/// alphabetical order. A proxy cannot forward an internal receiver brand.
#[test]
fn proxy_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/proxy_reads.js"));
    check(&realm, include_str!("cases/proxy_reads_2.js"));
    check(&realm, include_str!("cases/proxy_reads_3.js"));
}

/// Invalid styles and brands reject before later reads, while dependent
/// display restrictions run after the display getter. Guest throws survive.
#[test]
fn abrupt_completion() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/abrupt_completion.js"));
    for (expr, expected) in [
        (
            include_str!("cases/abrupt_completion_2.js"),
            include_str!("cases/abrupt_completion_3.js"),
        ),
        (
            include_str!("cases/abrupt_completion_4.js"),
            include_str!("cases/abrupt_completion_3.js"),
        ),
        (
            include_str!("cases/abrupt_completion_5.js"),
            include_str!("cases/abrupt_completion_3.js"),
        ),
        (
            include_str!("cases/abrupt_completion_6.js"),
            include_str!("cases/abrupt_completion_7.js"),
        ),
        (
            include_str!("cases/abrupt_completion_8.js"),
            include_str!("cases/abrupt_completion_7.js"),
        ),
        (
            include_str!("cases/abrupt_completion_9.js"),
            include_str!("cases/abrupt_completion_10.js"),
        ),
        (
            include_str!("cases/abrupt_completion_11.js"),
            include_str!("cases/abrupt_completion_7.js"),
        ),
        (
            include_str!("cases/abrupt_completion_12.js"),
            include_str!("cases/abrupt_completion_3.js"),
        ),
        (
            include_str!("cases/abrupt_completion_13.js"),
            include_str!("cases/abrupt_completion_10.js"),
        ),
        (
            include_str!("cases/abrupt_completion_14.js"),
            include_str!("cases/abrupt_completion_10.js"),
        ),
        (
            include_str!("cases/abrupt_completion_15.js"),
            include_str!("cases/abrupt_completion_7.js"),
        ),
        (
            include_str!("cases/abrupt_completion_16.js"),
            include_str!("cases/abrupt_completion_7.js"),
        ),
        (
            include_str!("cases/abrupt_completion_17.js"),
            include_str!("cases/abrupt_completion_3.js"),
        ),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/abrupt_completion.js.in"),
                expr = expr,
                expected = expected
            ),
        );
    }
}

/// Both example codecs preserve aliases, the supported numbering
/// extension, the duration's own brand and the cumulative fuel budget.
#[test]
fn snapshot() {
    let policy = Policy::default();
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, include_str!("cases/snapshot.js"));
        let mut output = Output::new(codec);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            check(instance, include_str!("cases/snapshot_2.js"));
        }
        let original = realm.snapshot(&mut Output::new(codec)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(codec)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );
    }
}

/// Recursive guest getters consume guest frames on a fixed native stack.
/// Frame exhaustion bypasses the guest catch clause in either preset.
#[test]
fn nested_reads() {
    let script = include_str!("cases/nested_reads.js");
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(4));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A subsecond smaller than the chosen precision still exposes seconds.
/// Text hours stay outside the clock, so they cannot force a zero minute.
#[test]
fn partial_clock_before_truncation() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        include_str!("cases/partial_clock_before_truncation.js"),
    );
}

/// A supported numbering system override is canonicalized. An unknown
/// well-formed system preserves the locale extension and fractional defaults.
#[test]
fn numbering_system_override() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/numbering_system_override.js"));
}

/// Invalid receivers and locale options reject before any later getter
/// can replace the required error with an unrelated guest exception.
#[test]
fn reject_before_later_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/reject_before_later_reads.js"));
}

/// A primitive prototype from a proxy requires a metered walk to the
/// target realm. Exhaustion after the getter returns bypasses guest catch.
#[test]
fn prototype_fallback_fuel() {
    let policy = Policy::default();
    let [direct, fallback] = [0, 1].map(|i| {
        let source = format!(include_str!("cases/prototype_fallback_fuel.js.in"), i = i);
        run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap()
    });
    for mut policy in [policy, Policy::permissive()] {
        let [direct_cost, fallback_cost] = [&direct, &fallback].map(|program| {
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(run(realm.execute(program)), Ok(Value::Object(_))));
            let checkpoint = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            checkpoint.budget().used(Resource::Fuel)
        });
        assert!(fallback_cost > direct_cost);
        policy.set(Resource::Fuel, Limit::Finite(direct_cost));
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&direct)),
            Ok(Value::Object(_))
        ));
        let realm = Realm::new(&Local, &policy);
        assert!(jillclimb_host::poll(realm.execute(&fallback)).is_pending());
        assert!(matches!(
            run(realm.execute(&direct)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}
