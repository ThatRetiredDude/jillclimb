//! Measured URI and join producers cannot report output they did not write.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Claiming the predicted width used to conceal shortened host output.
#[test]
fn exact_output_has_no_producer_length() {
    check(
        include_str!("clients_cases/exact_output_has_no_producer_length.pass.rs"),
        include_str!("clients_cases/exact_output_has_no_producer_length.fail.rs"),
    );
}

/// The private write cursor cannot skip a region of discarded output.
#[test]
fn cursor_is_private() {
    check(
        include_str!("clients_cases/cursor_is_private.pass.rs"),
        include_str!("clients_cases/cursor_is_private.fail.rs"),
    );
}

/// Retained composition slots cannot escape the unpublished string.
#[test]
fn rewrite_before_publication() {
    check(
        include_str!("clients_cases/rewrite_before_publication.pass.rs"),
        include_str!("clients_cases/rewrite_before_publication.fail.rs"),
    );
}
