//! Array creation distinguishes a property index from the new length.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot pass a length that would name an ordinary property.
#[test]
fn append_requires_an_index() {
    check(
        include_str!("clients_cases/append_requires_an_index.pass.rs"),
        include_str!("clients_cases/append_requires_an_index.fail.rs"),
    );
}
