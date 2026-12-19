//! Typed array initializers determine their allocation shape.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot fill a longer allocation from a shorter element list
/// or substitute a raw plan after checking an alias or decoding a string.
#[test]
fn layout_and_source_stay_together() {
    check(
        include_str!("allocation_cases/layout_and_source_stay_together.pass.rs"),
        include_str!("allocation_cases/layout_and_source_stay_together.fail.rs"),
    );
    check(
        include_str!("allocation_cases/layout_and_source_stay_together.pass.rs"),
        include_str!("allocation_cases/layout_and_source_stay_together_2.fail.rs"),
    );
}

/// The copy takes a local object, never a caller-edited backing witness.
#[test]
fn copy_resolves_its_view() {
    check(
        include_str!("allocation_cases/copy_resolves_its_view.pass.rs"),
        include_str!("allocation_cases/copy_resolves_its_view.fail.rs"),
    );
}
