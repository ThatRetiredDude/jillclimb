//! A private register index is inseparable from its analyzed image.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Restore cannot retarget a prepared index or overwrite the flow rows.
#[test]
fn image_and_rows_are_fixed() {
    check(
        include_str!("layout_client_cases/image_and_rows_are_fixed.pass.rs"),
        include_str!("layout_client_cases/image_and_rows_are_fixed.fail.rs"),
    );
    check(
        include_str!("layout_client_cases/image_and_rows_are_fixed.pass.rs"),
        include_str!("layout_client_cases/image_and_rows_are_fixed_2.fail.rs"),
    );
}

/// A raw flow worklist has no private register index.
#[test]
fn scopes_require_both_passes() {
    check(
        include_str!("layout_client_cases/scopes_require_both_passes.pass.rs"),
        include_str!("layout_client_cases/scopes_require_both_passes.fail.rs"),
    );
}
