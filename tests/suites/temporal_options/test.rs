//! Temporal arithmetic and option order through the public embedding API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{Policy, Realm};
use jillclimb_host::Local;
use jillclimb_temporal_options::State;
use jillclimb_temporal_test::check;

/// Clock fields reset half-even parity at the next larger field.
/// Instant rounding uses epoch parity and accepts divisors of a day.
#[test]
fn clocks_and_instants() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/clocks_and_instants.js"),
        include_str!("cases/clocks_and_instants_2.js"),
        include_str!("cases/clocks_and_instants_3.js"),
        include_str!("cases/clocks_and_instants_4.js"),
        include_str!("cases/clocks_and_instants_5.js"),
        include_str!("cases/clocks_and_instants_6.js"),
        include_str!("cases/clocks_and_instants_7.js"),
    ] {
        check(&realm, script);
    }
}

/// The default largest unit depends on the receiver. Directed rounding
/// for since reverses the mode before the final negation.
#[test]
fn differences() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/differences.js"),
        include_str!("cases/differences_2.js"),
        include_str!("cases/differences_3.js"),
        include_str!("cases/differences_4.js"),
        include_str!("cases/differences_5.js"),
    ] {
        check(&realm, script);
    }
}

/// A short day rounds at the midpoint of its elapsed length. A calendar
/// difference preserves the day even when the elapsed hours differ.
#[test]
fn spring_transition() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/spring_transition.js"),
        include_str!("cases/spring_transition_2.js"),
        include_str!("cases/spring_transition_3.js"),
        include_str!("cases/spring_transition_4.js"),
        include_str!("cases/spring_transition_5.js"),
    ] {
        check(&realm, script);
    }
}

/// A difference across midnight preserves both occurrences of a repeated hour.
#[test]
fn repeated_hour() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/repeated_hour.js"));
}

/// Rounding across a long day uses the true distance to its boundary.
#[test]
fn repeated_hour_rounding() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/repeated_hour_rounding.js"));
}

/// Month rounding uses the relative calendar. An explicitly supplied
/// automatic largest unit satisfies the requirement for a unit.
#[test]
fn duration_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/duration_options.js"),
        include_str!("cases/duration_options_2.js"),
        include_str!("cases/duration_options_3.js"),
        include_str!("cases/duration_options_4.js"),
    ] {
        check(&realm, script);
    }
}

/// Rounding reads options in alphabetical order and validates the relative
/// operand before proceeding to the increment or total unit.
#[test]
fn observable_reads() {
    assert!(size_of::<State>() <= 24);
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/observable_reads.js"));
    for script in [
        include_str!("cases/observable_reads_2.js"),
        include_str!("cases/observable_reads_3.js"),
        include_str!("cases/observable_reads_4.js"),
        include_str!("cases/observable_reads_5.js"),
        include_str!("cases/observable_reads_6.js"),
        include_str!("cases/observable_reads_7.js"),
        include_str!("cases/observable_reads_8.js"),
    ] {
        check(&realm, script);
    }
}

/// Missing required arguments, invalid units and increments produce the
/// correct guest error even when the two operands are identical.
#[test]
fn malformed_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/malformed_options.js"));
    for (operation, expected) in [
        (include_str!("cases/malformed_options_2.js"), "TypeError"),
        (include_str!("cases/malformed_options_3.js"), "TypeError"),
        (include_str!("cases/malformed_options_4.js"), "TypeError"),
        (include_str!("cases/malformed_options_5.js"), "TypeError"),
        (include_str!("cases/malformed_options_6.js"), "TypeError"),
        (include_str!("cases/malformed_options_7.js"), "TypeError"),
        (include_str!("cases/malformed_options_8.js"), "RangeError"),
        (include_str!("cases/malformed_options_9.js"), "RangeError"),
        (include_str!("cases/malformed_options_10.js"), "RangeError"),
        (include_str!("cases/malformed_options_11.js"), "RangeError"),
        (include_str!("cases/malformed_options_12.js"), "RangeError"),
        (include_str!("cases/malformed_options_13.js"), "RangeError"),
        (include_str!("cases/malformed_options_14.js"), "RangeError"),
        (include_str!("cases/malformed_options_15.js"), "RangeError"),
        (include_str!("cases/malformed_options_16.js"), "RangeError"),
        (include_str!("cases/malformed_options_17.js"), "RangeError"),
        (include_str!("cases/malformed_options_18.js"), "RangeError"),
        (include_str!("cases/malformed_options_19.js"), "RangeError"),
        (include_str!("cases/malformed_options_20.js"), "RangeError"),
        (include_str!("cases/malformed_options_21.js"), "RangeError"),
        (include_str!("cases/malformed_options_22.js"), "RangeError"),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/malformed_options.js.in"),
                operation = operation,
                expected = expected
            ),
        );
    }
}
