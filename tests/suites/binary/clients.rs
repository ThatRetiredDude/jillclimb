//! Width and input contracts for binary element clients.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A binary32 encoding cannot enter a binary16 decoder.
#[test]
fn mixed_float_widths() {
    check(
        include_str!("clients_cases/mixed_float_widths.pass.rs"),
        include_str!("clients_cases/mixed_float_widths.fail.rs"),
    );
}

/// A `Float16` view cannot hold a four-byte element.
#[test]
fn element_width() {
    check(
        include_str!("clients_cases/element_width.pass.rs"),
        include_str!("clients_cases/element_width.fail.rs"),
    );
}

/// A Number coercion cannot feed a `BigInt` destination.
#[test]
fn bigint_input() {
    check(
        include_str!("clients_cases/bigint_input.pass.rs"),
        include_str!("clients_cases/bigint_input.fail.rs"),
    );
}
