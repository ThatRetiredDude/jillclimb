//! Temporal scripts through the public compilation and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{CompileOptions, ExecutionError, Fault, Policy, Realm, compile};
use jillclimb_host::{Local, run};
use jillclimb_temporal_test::check;

/// Temporal values use their own private slot and original prototype.
/// Getter results and Date conversion preserve subsecond precision.
#[test]
fn constructors_and_getters() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/constructors_and_getters.js"),
        include_str!("cases/constructors_and_getters_2.js"),
        include_str!("cases/constructors_and_getters_3.js"),
        include_str!("cases/constructors_and_getters_4.js"),
        include_str!("cases/constructors_and_getters_5.js"),
        include_str!("cases/constructors_and_getters_6.js"),
        include_str!("cases/constructors_and_getters_7.js"),
        include_str!("cases/constructors_and_getters_8.js"),
        include_str!("cases/constructors_and_getters_9.js"),
        include_str!("cases/constructors_and_getters_10.js"),
        include_str!("cases/constructors_and_getters_11.js"),
    ] {
        check(&realm, script);
    }
}

/// Guest coercions return to an explicit frame. Required arguments,
/// calendar errors and thrown values preserve their order and type.
#[test]
fn coercions_and_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/coercions_and_errors.js"),
        include_str!("cases/coercions_and_errors_2.js"),
        include_str!("cases/coercions_and_errors_3.js"),
        include_str!("cases/coercions_and_errors_4.js"),
        include_str!("cases/coercions_and_errors_5.js"),
        include_str!("cases/coercions_and_errors_6.js"),
    ] {
        check(&realm, script);
    }
}

/// Reading the deterministic default zone needs no clock. Missing clock
/// authority remains a terminal failure even when all quotas are disabled.
#[test]
fn clock_authority() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, include_str!("cases/clock_authority.js"));
        let source = include_str!("cases/clock_authority_2.js");
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(_)))
        ));
    }
}

/// Deep coercions use the metered guest stack on a small native stack.
#[test]
fn nested_constructor_coercions() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            check(
                &realm,
                include_str!("cases/nested_constructor_coercions.js"),
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Constructor arguments always use ISO coordinates. The selected calendar
/// changes observable fields and era transitions without changing the day.
#[test]
fn calendar_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/calendar_fields.js"));
    check(&realm, include_str!("cases/calendar_fields_2.js"));
}

/// Cross-conversions preserve nanoseconds and calendar identities.
#[test]
fn conversions() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/conversions.js"),
        include_str!("cases/conversions_2.js"),
        include_str!("cases/conversions_3.js"),
        include_str!("cases/conversions_4.js"),
        include_str!("cases/conversions_5.js"),
    ] {
        check(&realm, script);
    }
}

/// Zone direction and gap policy are read once, before transition lookup.
/// Errors from observable getter and coercion calls preserve guest identity.
#[test]
fn zone_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/zone_options.js"),
        include_str!("cases/zone_options_2.js"),
        include_str!("cases/zone_options_3.js"),
        include_str!("cases/zone_options_4.js"),
        include_str!("cases/zone_options_5.js"),
        include_str!("cases/zone_options_6.js"),
    ] {
        check(&realm, script);
    }
}

/// Temporal continuations share storage with other VM activations.
#[test]
fn continuation_layout() {
    assert!(align_of::<jillclimb_temporal_builtin::Resume>() <= align_of::<u64>());
    assert!(size_of::<jillclimb_temporal_builtin::Resume>() <= 160);
}

/// Epoch limits are inclusive. Invalid epochs precede zone validation,
/// and a Date conversion rejects an unbranded receiver without coercion.
#[test]
fn epoch_boundaries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, include_str!("cases/epoch_boundaries.js"));
    }
}

/// Both numeric conversion hooks run before the prototype lookup.
/// An invalid calendar or date stops construction before that lookup.
#[test]
fn constructor_prototype_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/constructor_prototype_order.js"));
}

/// Prototype and overflow getters cannot change the validated duration
/// or the signed operand saved by subtraction.
#[test]
fn duration_across_getters() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/duration_across_getters.js"));
}

/// In a skipped local hour no offset can match. Applying an explicit
/// offset and resolving wall time can select instants one hour apart.
#[test]
fn offset_during_gap() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/offset_during_gap.js"));
}
