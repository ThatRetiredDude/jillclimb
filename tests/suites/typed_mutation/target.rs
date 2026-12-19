//! Bulk writes after a guest callback require a checked destination.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A sort continuation cannot pass an unchecked ID or conjure a new
/// destination from a different call's receiver.
#[test]
fn sorted_prefix_requires_write_permission() {
    check(
        include_str!("target_cases/sorted_prefix_requires_write_permission.pass.rs"),
        include_str!("target_cases/sorted_prefix_requires_write_permission.fail.rs"),
    );
    check(
        include_str!("target_cases/sorted_prefix_requires_write_permission.pass.rs"),
        include_str!("target_cases/sorted_prefix_requires_write_permission_2.fail.rs"),
    );
    check(
        include_str!("target_cases/sorted_prefix_requires_write_permission.pass.rs"),
        include_str!("target_cases/sorted_prefix_requires_write_permission_3.fail.rs"),
    );
    check(
        include_str!("target_cases/sorted_prefix_requires_write_permission.pass.rs"),
        include_str!("target_cases/sorted_prefix_requires_write_permission_4.fail.rs"),
    );
}

/// Offset conversion cannot exchange a set source. Fill and copyWithin also
/// keep their unconverted range arguments across guest calls.
#[test]
fn resume_without_arguments() {
    check(
        include_str!("target_cases/resume_without_arguments.pass.rs"),
        include_str!("target_cases/resume_without_arguments.fail.rs"),
    );
}
