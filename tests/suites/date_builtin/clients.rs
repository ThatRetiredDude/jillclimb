//! A resumed Date operation keeps its original destination.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_compile_fail::check;

/// No argument list can replace the unconverted fields after coercion.
#[test]
fn no_replacement_call() {
    check(
        include_str!("clients_cases/no_replacement_call.pass.rs"),
        include_str!("clients_cases/no_replacement_call.fail.rs"),
    );
}

/// Rust rejects replacing the captured receiver or the admitted payer.
#[test]
fn no_replacement_slot_or_payer() {
    check(
        include_str!("clients_cases/no_replacement_slot_or_payer.pass.rs"),
        include_str!("clients_cases/no_replacement_slot_or_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_replacement_slot_or_payer.pass.rs"),
        include_str!("clients_cases/no_replacement_slot_or_payer_2.fail.rs"),
    );
}
