//! Only committed integer identities cross the storage interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The discarded integer slot can be reused. A fallible write cannot
/// observe or retain that ID before an interning operation succeeds.
#[test]
fn no_early_id() {
    check(
        include_str!("clients_cases/no_early_id.pass.rs"),
        include_str!("clients_cases/no_early_id.fail.rs"),
    );
}

/// Clients can observe an integer only after its reservation commits.
/// The public store doesn't export the internal heap staging callback.
#[test]
fn private_staging() {
    // Publishing a prepared ID consumes the only write authority.
    check(
        include_str!("clients_cases/private_staging.pass.rs"),
        include_str!("clients_cases/private_staging.fail.rs"),
    );
    check(
        include_str!("clients_cases/private_staging.pass.rs"),
        include_str!("clients_cases/private_staging_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/private_staging.pass.rs"),
        include_str!("clients_cases/private_staging_3.fail.rs"),
    );
}

/// The table and payer cannot be replaced under an admitted conversion.
#[test]
fn existing_integer() {
    check(
        include_str!("clients_cases/existing_integer.pass.rs"),
        include_str!("clients_cases/existing_integer.fail.rs"),
    );
    check(
        include_str!("clients_cases/existing_integer.pass.rs"),
        include_str!("clients_cases/existing_integer_2.fail.rs"),
    );
}

/// A scratch writer can poll its payer but cannot refund a retained integer.
#[test]
fn no_memory_refund() {
    check(
        include_str!("clients_cases/no_memory_refund.pass.rs"),
        include_str!("clients_cases/no_memory_refund.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_memory_refund_2.pass.rs"),
        include_str!("clients_cases/no_memory_refund_2.fail.rs"),
    );
}

/// No iterator can lie about its size or run a destructor after publication.
#[test]
fn constant_requires_word_slice() {
    check(
        include_str!("clients_cases/constant_requires_word_slice.pass.rs"),
        include_str!("clients_cases/constant_requires_word_slice.fail.rs"),
    );
}

/// A temporary limb allocation keeps its own cancellation source alive.
#[test]
fn scratch_borrows_issuer() {
    check(
        include_str!("clients_cases/scratch_borrows_issuer.pass.rs"),
        include_str!("clients_cases/scratch_borrows_issuer.fail.rs"),
    );
}

/// A traced store cannot be replaced under a plan or relocated twice.
#[test]
fn single_integer_relocation() {
    check(
        include_str!("clients_cases/single_integer_relocation.pass.rs"),
        include_str!("clients_cases/single_integer_relocation.fail.rs"),
    );
    check(
        include_str!("clients_cases/single_integer_relocation.pass.rs"),
        include_str!("clients_cases/single_integer_relocation_2.fail.rs"),
    );
}

// Copying an issued ID preserves provenance. A slot number cannot recreate it.
#[test]
fn no_slot_conversion() {
    check(
        include_str!("clients_cases/no_slot.pass.rs"),
        include_str!("clients_cases/no_slot.fail.rs"),
    );
}
