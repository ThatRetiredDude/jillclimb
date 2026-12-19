//! Guest spelling cannot silently become ordinary UTF-8 during rendering.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Accessing a source span has no escape hatch for raw surrogate markers.
#[test]
fn encoded_bytes_are_private() {
    check(
        include_str!("encoding_cases/encoded_bytes_are_private.pass.rs"),
        include_str!("encoding_cases/encoded_bytes_are_private.fail.rs"),
    );
}

/// Program no longer offers a byte slice of marker-encoded source.
#[test]
fn program_preserves_encoding() {
    check(
        include_str!("encoding_cases/program_preserves_encoding.pass.rs"),
        include_str!("encoding_cases/program_preserves_encoding.fail.rs"),
    );
}
