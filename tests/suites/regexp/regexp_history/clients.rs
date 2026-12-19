//! Legacy history cannot name arbitrary capture slots or forge inline text.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The nine numbered accessors are distinct from the whole match.
#[test]
fn capture_slots_are_closed() {
    check(
        include_str!("clients_cases/capture_slots_are_closed.pass.rs"),
        include_str!("clients_cases/capture_slots_are_closed.fail.rs"),
    );
}

/// Inline subjects can only come from checked input or an empty default.
#[test]
fn ascii_extent_is_private() {
    check(
        include_str!("clients_cases/ascii_extent_is_private.pass.rs"),
        include_str!("clients_cases/ascii_extent_is_private.fail.rs"),
    );
}

/// Tracing reads an immutable source and supplies a complete replacement.
#[test]
fn trace_keeps_the_original_head() {
    check(
        include_str!("clients_cases/trace_keeps_the_original_head.pass.rs"),
        include_str!("clients_cases/trace_keeps_the_original_head.fail.rs"),
    );
}
