//! Source and options stay bound to the parser's admitted tree.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Parsing null must not let a cache entry for true publish a null constant.
#[test]
fn cannot_replace_source() {
    check(
        include_str!("parsed_clients_cases/cannot_replace_source.pass.rs"),
        include_str!("parsed_clients_cases/cannot_replace_source.fail.rs"),
    );
}

/// A different goal or strictness requires parsing again.
#[test]
fn cannot_replace_options() {
    check(
        include_str!("parsed_clients_cases/cannot_replace_source.pass.rs"),
        include_str!("parsed_clients_cases/cannot_replace_options.fail.rs"),
    );
}

/// Arbitrary syntax cannot acquire the current source identity.
#[test]
fn cannot_replace_nodes() {
    check(
        include_str!("parsed_clients_cases/cannot_replace_source.pass.rs"),
        include_str!("parsed_clients_cases/cannot_replace_nodes.fail.rs"),
    );
}

/// The tree stays charged to the same meter through both lowering passes.
#[test]
fn cannot_lower_on_another_meter() {
    check(
        include_str!("parsed_clients_cases/cannot_replace_source.pass.rs"),
        include_str!("parsed_clients_cases/cannot_lower_on_another_meter.fail.rs"),
    );
}
