//! Date slot construction requires a clipped time or an invalid date.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A fractional slot formerly reached the writer and failed only on restore.
#[test]
fn date_requires_clipped_time() {
    check(
        include_str!("clients_cases/date_requires_clipped_time.pass.rs"),
        include_str!("clients_cases/date_requires_clipped_time.fail.rs"),
    );
}
