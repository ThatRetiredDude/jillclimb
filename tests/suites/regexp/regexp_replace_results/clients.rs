//! Named replacement reads and writes have distinct continuations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only a pending read can save a pair. The returned scanner cannot write another.
#[test]
fn save_requires_pending_lookup() {
    check(
        include_str!("clients_cases/save_requires_pending_lookup.pass.rs"),
        include_str!("clients_cases/save_requires_pending_lookup.fail.rs"),
    );
}
