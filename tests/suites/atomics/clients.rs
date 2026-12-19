//! Permissions retained by Atomics across guest argument conversions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A read or wait check cannot authorize store or read-modify-write.
#[test]
fn writes_require_early_mutability_check() {
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/writes_require_early_mutability_check.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/writes_require_early_mutability_check_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/writes_require_early_mutability_check_3.fail.rs"),
    );
}

/// Wait addresses can only come from shared signed words. The caller
/// cannot change the comparison width independently of the address.
#[test]
fn waits_require_shared_signed_words() {
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/waits_require_shared_signed_words.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/waits_require_shared_signed_words_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/writes_require_early_mutability_check.pass.rs"),
        include_str!("clients_cases/waits_require_shared_signed_words_3.fail.rs"),
    );
}

/// A local slice or shared lane cannot be saved across a suspension.
#[test]
fn atomic_write_requires_a_fresh_grant() {
    check(
        include_str!("clients_cases/atomic_write_requires_a_fresh_grant.pass.rs"),
        include_str!("clients_cases/atomic_write_requires_a_fresh_grant.fail.rs"),
    );
}
