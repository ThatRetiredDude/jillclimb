#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A length getter cannot substitute a new separator or locale options.
#[test]
fn resume_with_original_arguments() {
    check(
        include_str!("clients_cases/resume_with_original_arguments.pass.rs"),
        include_str!("clients_cases/resume_with_original_arguments.fail.rs"),
    );
}
