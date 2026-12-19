#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A formatter reply cannot supply a replacement receiver or argument list.
#[test]
fn original_inputs() {
    check(
        include_str!("resume_clients_cases/original_inputs.pass.rs"),
        include_str!("resume_clients_cases/original_inputs.fail.rs"),
    );
}
