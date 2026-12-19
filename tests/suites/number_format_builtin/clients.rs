//! Constructor replies carry exactly the outstanding callback result.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A reply cannot supply a second receiver, new target, locale or options.
#[test]
fn original_arguments() {
    check(
        include_str!("clients_cases/original_arguments.pass.rs"),
        include_str!("clients_cases/original_arguments.fail.rs"),
    );
}

/// A host cannot separate a retained endpoint from its integer table stamp.
#[test]
fn opaque_operands() {
    check(
        include_str!("clients_cases/opaque_operands.pass.rs"),
        include_str!("clients_cases/opaque_operands.fail.rs"),
    );
}
