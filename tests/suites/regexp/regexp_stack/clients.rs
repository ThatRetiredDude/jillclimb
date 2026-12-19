//! The payer remains exclusively borrowed until matcher storage is released.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Storage cannot outlive its charge or admit growth against a peer.
#[test]
fn stack_keeps_its_payer() {
    check(
        include_str!("clients_cases/stack_keeps_its_payer.pass.rs"),
        include_str!("clients_cases/stack_keeps_its_payer.fail.rs"),
    );
    check(
        include_str!("clients_cases/stack_keeps_its_payer.pass.rs"),
        include_str!("clients_cases/stack_keeps_its_payer_2.fail.rs"),
    );
}

/// A caller cannot detach bounds to pair with another search's captures.
#[test]
fn match_borrows_its_groups() {
    check(
        include_str!("clients_cases/match_borrows_its_groups.pass.rs"),
        include_str!("clients_cases/match_borrows_its_groups.fail.rs"),
    );
}

/// Only a paused matcher issues the prefix check, and a copy consumes it.
#[test]
fn growth_source_is_single_use() {
    check(
        include_str!("clients_cases/growth_source_is_single_use.pass.rs"),
        include_str!("clients_cases/growth_source_is_single_use.fail.rs"),
    );
    check(
        include_str!("clients_cases/growth_source_is_single_use.pass.rs"),
        include_str!("clients_cases/growth_source_is_single_use_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/growth_source_is_single_use.pass.rs"),
        include_str!("clients_cases/growth_source_is_single_use_3.fail.rs"),
    );
}

/// A manually driven search cannot replace its checked prefix with a count.
#[test]
fn replacement_growth_requires_the_source() {
    check(
        include_str!("clients_cases/replacement_growth_requires_the_source.pass.rs"),
        include_str!("clients_cases/replacement_growth_requires_the_source.fail.rs"),
    );
    check(
        include_str!("clients_cases/replacement_growth_requires_the_source.pass.rs"),
        include_str!("clients_cases/replacement_growth_requires_the_source_2.fail.rs"),
    );
}

/// A malformed group must not silently become an unmatched capture.
#[test]
fn capture_distinguishes_storage_damage() {
    check(
        include_str!("clients_cases/capture_distinguishes_storage_damage.pass.rs"),
        include_str!("clients_cases/capture_distinguishes_storage_damage.fail.rs"),
    );
}
