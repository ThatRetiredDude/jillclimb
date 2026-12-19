//! Operand interpretation retains the original Temporal conversion.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Instant parsing may ignore calendar annotations that `PlainDate` must reject.
#[test]
fn cannot_reinterpret_instant_as_date() {
    check(
        include_str!("clients_cases/cannot_reinterpret_instant_as_date.pass.rs"),
        include_str!("clients_cases/cannot_reinterpret_instant_as_date.fail.rs"),
    );
}

/// ISO month-day conversion may discard the century before the final read.
#[test]
fn collected_fields_cannot_change_calendar() {
    check(
        include_str!("clients_cases/collected_fields_cannot_change_calendar.pass.rs"),
        include_str!("clients_cases/collected_fields_cannot_change_calendar.fail.rs"),
    );
}
