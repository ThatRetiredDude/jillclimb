//! Temporal addition through the public compiler and VM.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{Policy, Realm};
use jillclimb_host::Local;
use jillclimb_temporal_test::check;

/// Calendar addition regulates the target month before adding days.
/// Signed fractional days truncate on a date and carry on a date-time.
#[test]
fn addition() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/addition.js"),
        include_str!("cases/addition_2.js"),
        include_str!("cases/addition_3.js"),
        include_str!("cases/addition_4.js"),
        include_str!("cases/addition_5.js"),
        include_str!("cases/addition_6.js"),
        include_str!("cases/addition_7.js"),
        include_str!("cases/addition_8.js"),
    ] {
        check(&realm, script);
    }
}

/// Zoned date units follow wall time across daylight saving transitions.
/// Fixed units and zero additions preserve the instant in a fold.
#[test]
fn transitions() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/transitions.js"),
        include_str!("cases/transitions_2.js"),
        include_str!("cases/transitions_3.js"),
    ] {
        check(&realm, script);
    }
}

/// A duration is converted first. Only methods that accept an overflow
/// option can observe it. An abrupt completion preserves the original value.
#[test]
fn options_and_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/options_and_errors.js"),
        include_str!("cases/options_and_errors_2.js"),
        include_str!("cases/options_and_errors_3.js"),
        include_str!("cases/options_and_errors_4.js"),
        include_str!("cases/options_and_errors_5.js"),
        include_str!("cases/options_and_errors_6.js"),
        include_str!("cases/options_and_errors_7.js"),
        include_str!("cases/options_and_errors_8.js"),
        include_str!("cases/options_and_errors_9.js"),
        include_str!("cases/options_and_errors_10.js"),
    ] {
        check(&realm, script);
    }
}
