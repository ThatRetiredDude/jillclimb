//! Only settled option reads may produce a Temporal string.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A pending getter cannot enter the publication arm.
#[test]
fn pending_read() {
    check(
        include_str!("clients_cases/pending_read.pass.rs"),
        include_str!("clients_cases/pending_read.fail.rs"),
    );
}
