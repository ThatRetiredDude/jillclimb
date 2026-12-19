//! Verbatim JSON output requires a parsed primitive.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A plain heap string cannot bypass JSON quoting.
#[test]
fn raw_output_requires_syntax_proof() {
    check(
        include_str!("clients_cases/raw_output_requires_syntax_proof.pass.rs"),
        include_str!("clients_cases/raw_output_requires_syntax_proof.fail.rs"),
    );
}

/// An unchecked UTF-16 slice cannot acquire the primitive syntax brand.
#[test]
fn syntax_requires_parse() {
    check(
        include_str!("clients_cases/syntax_requires_parse.pass.rs"),
        include_str!("clients_cases/syntax_requires_parse.fail.rs"),
    );
}

/// Numbers must pass through the non-finite to null conversion.
#[test]
fn number_output_requires_finite() {
    check(
        include_str!("clients_cases/number_output_requires_finite.pass.rs"),
        include_str!("clients_cases/number_output_requires_finite.fail.rs"),
    );
}

/// An array object cannot masquerade as a captured replacer list.
#[test]
fn options_require_captured_keys() {
    check(
        include_str!("clients_cases/options_require_captured_keys.pass.rs"),
        include_str!("clients_cases/options_require_captured_keys.fail.rs"),
    );
}

/// An unconverted value cannot request inline spelling.
#[test]
fn keys_require_conversion() {
    check(
        include_str!("clients_cases/keys_require_conversion.pass.rs"),
        include_str!("clients_cases/keys_require_conversion.fail.rs"),
    );
}
