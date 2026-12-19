//! Native callbacks consume precisely the match sequence discovered for them.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Only discovery can issue a plan. Replaying an edited cursor, supplying
/// a different input or starting the same plan twice is ill-typed.
#[test]
fn callback_discovery_is_single_use() {
    check(
        include_str!("clients_cases/callback_discovery_is_single_use.pass.rs"),
        include_str!("clients_cases/callback_discovery_is_single_use.fail.rs"),
    );
    check(
        include_str!("clients_cases/callback_discovery_is_single_use.pass.rs"),
        include_str!("clients_cases/callback_discovery_is_single_use_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/callback_discovery_is_single_use.pass.rs"),
        include_str!("clients_cases/callback_discovery_is_single_use_3.fail.rs"),
    );
}

/// A detached cursor has no editable receiver slot.
#[test]
fn replay_retains_its_receiver() {
    check(
        include_str!("clients_cases/replay_retains_its_receiver.pass.rs"),
        include_str!("clients_cases/replay_retains_its_receiver.fail.rs"),
    );
    // Subsequent callbacks cannot carry an earlier index update.
    check(
        include_str!("clients_cases/replay_retains_its_receiver.pass.rs"),
        include_str!("clients_cases/replay_retains_its_receiver_2.fail.rs"),
    );
}
