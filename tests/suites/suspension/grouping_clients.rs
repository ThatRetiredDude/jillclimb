//! Reading sorted parked frames requires the completed permutation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A bare table's scratch words might still contain uniqueness links.
#[test]
fn ungrouped_table_cannot_read_permutation() {
    check(
        include_str!("grouping_clients_cases/ungrouped_table_cannot_read_permutation.pass.rs"),
        include_str!("grouping_clients_cases/ungrouped_table_cannot_read_permutation.fail.rs"),
    );
}

/// A new identity index cannot overwrite the borrowed permutation.
#[test]
fn uniqueness_cannot_invalidate_live_groups() {
    check(
        include_str!("grouping_clients_cases/ungrouped_table_cannot_read_permutation.pass.rs"),
        include_str!("grouping_clients_cases/uniqueness_cannot_invalidate_live_groups.fail.rs"),
    );
}

/// A host can move opaque rows but cannot redirect a resident identity.
#[test]
fn parked_row_identity_is_private() {
    check(
        include_str!("grouping_clients_cases/parked_row_identity_is_private.pass.rs"),
        include_str!("grouping_clients_cases/parked_row_identity_is_private.fail.rs"),
    );
}

/// Marking cannot rewrite an image or reacquire its table before commit.
#[test]
fn parked_collection_borrow() {
    check(
        include_str!("grouping_clients_cases/parked_collection_borrow.pass.rs"),
        include_str!("grouping_clients_cases/parked_collection_borrow.fail.rs"),
    );
    check(
        include_str!("grouping_clients_cases/parked_collection_borrow.pass.rs"),
        include_str!("grouping_clients_cases/parked_collection_borrow_2.fail.rs"),
    );
    // A popped frame requires a callback to scan the register window.
    check(
        include_str!("grouping_clients_cases/parked_collection_borrow.pass.rs"),
        include_str!("grouping_clients_cases/parked_collection_borrow_3.fail.rs"),
    );
}

/// Register decoding may consult indices but cannot retire a different plan.
#[test]
fn frame_decoder_cannot_replace_the_workspace() {
    check(
        include_str!("grouping_clients_cases/frame_decoder_cannot_replace_the_workspace.pass.rs"),
        include_str!("grouping_clients_cases/frame_decoder_cannot_replace_the_workspace.fail.rs"),
    );
}

/// A grouped image requires both the generator and frame identity domains.
#[test]
fn grouping_cannot_omit_an_identity_domain() {
    check(
        include_str!("grouping_clients_cases/ungrouped_table_cannot_read_permutation.pass.rs"),
        include_str!("grouping_clients_cases/grouping_cannot_omit_an_identity_domain.fail.rs"),
    );
}
