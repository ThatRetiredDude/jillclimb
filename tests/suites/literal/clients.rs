//! Literal clients must preserve the source encoding and distinguish code points from scalars.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Scanning only the raw bytes of guest text would discard its surrogate markers.
#[test]
fn scan_requires_encoding() {
    check(
        include_str!("clients_cases/scan_requires_encoding.pass.rs"),
        include_str!("clients_cases/scan_requires_encoding.fail.rs"),
    );
}

/// A caller cannot change the interpretation of cooked units independently of raw units.
#[test]
fn encoding_is_fixed() {
    check(
        include_str!("clients_cases/encoding_is_fixed.pass.rs"),
        include_str!("clients_cases/encoding_is_fixed.fail.rs"),
    );
}

/// Identifiers must exclude lone surrogates even though literal escapes accept them.
#[test]
fn escape_requires_scalar_conversion() {
    check(
        include_str!("clients_cases/escape_requires_scalar_conversion.pass.rs"),
        include_str!("clients_cases/escape_requires_scalar_conversion.fail.rs"),
    );
}
