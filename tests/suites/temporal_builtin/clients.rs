//! Temporal callback types.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither the target nor any remaining operand is supplied on reply.
#[test]
fn cannot_redirect_constructor() {
    // A pending method or formatter cannot be stripped of its table.
    check(
        include_str!("clients_cases/cannot_redirect_constructor.pass.rs"),
        include_str!("clients_cases/cannot_redirect_constructor.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_redirect_constructor.pass.rs"),
        include_str!("clients_cases/cannot_redirect_constructor_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_redirect_constructor.pass.rs"),
        include_str!("clients_cases/cannot_redirect_constructor_3.fail.rs"),
    );
}
