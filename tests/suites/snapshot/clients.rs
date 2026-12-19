//! A snapshot record must report codec failures to the original decoder.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Nested records can read independently but cannot exchange their errors.
#[test]
fn codec_failure_stays_with_its_reader() {
    check(
        include_str!("clients_cases/codec_failure_stays_with_its_reader.pass.rs"),
        include_str!("clients_cases/codec_failure_stays_with_its_reader.fail.rs"),
    );
}

/// A restore section may test the receiver but never replace it to fit a foreign table.
#[test]
fn decoder_keeps_its_receiver() {
    check(
        include_str!("clients_cases/decoder_keeps_its_receiver.pass.rs"),
        include_str!("clients_cases/decoder_keeps_its_receiver.fail.rs"),
    );
}

/// Sections can inspect the expected layout. Copying a sibling reader's
/// writer would let a later program override an earlier version check.
#[test]
fn decoder_keeps_its_writer() {
    check(
        include_str!("clients_cases/decoder_keeps_its_writer.pass.rs"),
        include_str!("clients_cases/decoder_keeps_its_writer.fail.rs"),
    );
}

/// A durable root and a pre-collection heap slot can have the same number.
/// Only the receipt for the corresponding kind of identity can resolve it.
#[test]
fn durable_root_is_not_a_slot() {
    check(
        include_str!("clients_cases/durable_root_is_not_a_slot.pass.rs"),
        include_str!("clients_cases/durable_root_is_not_a_slot.fail.rs"),
    );
}

/// A restored handle number cannot replace the referent of a borrowed root.
#[test]
fn restore_creates_a_new_root_owner() {
    check(
        include_str!("clients_cases/restore_creates_a_new_root_owner.pass.rs"),
        include_str!("clients_cases/restore_creates_a_new_root_owner.fail.rs"),
    );
}

/// Direct callers cannot rebind installed roots to a new meter.
#[test]
fn fixed_root_payer() {
    check(
        include_str!("clients_cases/fixed_root_payer.pass.rs"),
        include_str!("clients_cases/fixed_root_payer.fail.rs"),
    );
}

/// Neither a live nor a restored service can be labeled with a sibling's account.
#[test]
fn service_issuer_comes_from_its_root() {
    check(
        include_str!("clients_cases/service_issuer_comes_from_its_root.pass.rs"),
        include_str!("clients_cases/service_issuer_comes_from_its_root.fail.rs"),
    );
    check(
        include_str!("clients_cases/service_issuer_comes_from_its_root.pass.rs"),
        include_str!("clients_cases/service_issuer_comes_from_its_root_2.fail.rs"),
    );
}

/// Relocation consumes the sole authority to edit the marked handles.
#[test]
fn cannot_relocate_host_roots_twice() {
    check(
        include_str!("clients_cases/cannot_relocate_host_roots_twice.pass.rs"),
        include_str!("clients_cases/cannot_relocate_host_roots_twice.fail.rs"),
    );
    check(
        include_str!("clients_cases/cannot_relocate_host_roots_twice_2.pass.rs"),
        include_str!("clients_cases/cannot_relocate_host_roots_twice_2.fail.rs"),
    );
}

/// Neither a local number nor the payer can identify a live root table.
#[test]
fn live_keys_keep_their_issuer() {
    check(
        include_str!("clients_cases/live_keys_keep_their_issuer.pass.rs"),
        include_str!("clients_cases/live_keys_keep_their_issuer.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_keys_keep_their_issuer.pass.rs"),
        include_str!("clients_cases/live_keys_keep_their_issuer_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_keys_keep_their_issuer.pass.rs"),
        include_str!("clients_cases/live_keys_keep_their_issuer_3.fail.rs"),
    );
}

/// A collector can move with its root mark but cannot exchange relocation maps.
#[test]
fn cannot_exchange_marked_collectors() {
    check(
        include_str!("clients_cases/cannot_exchange_marked_collectors.pass.rs"),
        include_str!("clients_cases/cannot_exchange_marked_collectors.fail.rs"),
    );
}

/// Lending a scanner cannot authorize relocating a second table on the same map.
#[test]
fn cannot_nest_root_marks() {
    check(
        include_str!("clients_cases/cannot_nest_root_marks.pass.rs"),
        include_str!("clients_cases/cannot_nest_root_marks.fail.rs"),
    );
}

/// A callback cannot substitute an unpaid byte count for its issuing budget.
#[test]
fn root_retention_requires_a_payer() {
    check(
        include_str!("clients_cases/root_retention_requires_a_payer.pass.rs"),
        include_str!("clients_cases/root_retention_requires_a_payer.fail.rs"),
    );
}

/// Validating a callback's heap must not grant the power to issue handle keys.
#[test]
fn root_binding_is_not_an_issuer() {
    check(
        include_str!("clients_cases/root_binding_is_not_an_issuer.pass.rs"),
        include_str!("clients_cases/root_binding_is_not_an_issuer.fail.rs"),
    );
}
