#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A prototype match cannot yield a deferred fallback property write.
#[test]
fn exclusive_receiver() {
    check(
        include_str!("resume_clients_cases/exclusive_receiver.pass.rs"),
        include_str!("resume_clients_cases/exclusive_receiver.fail.rs"),
    );
}
