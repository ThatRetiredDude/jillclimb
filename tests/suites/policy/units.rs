//! Refunds and storage transfers have distinct unit requirements.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Cumulative work cannot be protected by a refundable guard or released directly.
#[test]
fn work_is_irreversible() {
    check(
        include_str!("units_cases/work_is_irreversible.pass.rs"),
        include_str!("units_cases/work_is_irreversible.fail.rs"),
    );
    check(
        include_str!("units_cases/work_is_irreversible.pass.rs"),
        include_str!("units_cases/work_is_irreversible_2.fail.rs"),
    );
}

/// A downstream implementation cannot reclassify fuel as a live quota.
#[test]
fn units_are_sealed() {
    check(
        include_str!("units_cases/units_are_sealed.pass.rs"),
        include_str!("units_cases/units_are_sealed.fail.rs"),
    );
}

/// A frame cannot acquire protected storage or publish an image as paid for.
#[test]
fn storage_requires_bytes() {
    check(
        include_str!("units_cases/storage_requires_bytes.pass.rs"),
        include_str!("units_cases/storage_requires_bytes.fail.rs"),
    );
    check(
        include_str!("units_cases/storage_requires_bytes_2.pass.rs"),
        include_str!("units_cases/storage_requires_bytes_2.fail.rs"),
    );
}

/// Adoption consumes a single funded image. A program or another slot's
/// charge cannot stand in for that image.
#[test]
fn adoption_requires_reserved_program() {
    check(
        include_str!("units_cases/adoption_requires_reserved_program.pass.rs"),
        include_str!("units_cases/adoption_requires_reserved_program.fail.rs"),
    );
    check(
        include_str!("units_cases/adoption_requires_reserved_program.pass.rs"),
        include_str!("units_cases/adoption_requires_reserved_program_2.fail.rs"),
    );
}

/// A raw host buffer and a claimed size are not a payer for a live table.
#[test]
fn table_storage_requires_an_account() {
    check(
        include_str!("units_cases/table_storage_requires_an_account.pass.rs"),
        include_str!("units_cases/table_storage_requires_an_account.fail.rs"),
    );
}

/// A live table cannot use an external reservation to bypass its payer.
/// The unmetered prefix copy requires a byte guard throughout growth.
#[test]
fn prefix_requires_bytes() {
    check(
        include_str!("units_cases/prefix_requires_bytes.pass.rs"),
        include_str!("units_cases/prefix_requires_bytes.fail.rs"),
    );
    check(
        include_str!("units_cases/prefix_requires_bytes.pass.rs"),
        include_str!("units_cases/prefix_requires_bytes_2.fail.rs"),
    );
}

/// An unchecked allocation cannot stand in for published heap storage.
#[test]
fn heap_storage_requires_a_location() {
    check(
        include_str!("units_cases/heap_storage_requires_a_location.pass.rs"),
        include_str!("units_cases/heap_storage_requires_a_location.fail.rs"),
    );
}

/// A matching payer alone cannot stand in for admitted record storage.
#[test]
fn bound_tables_require_a_record_location() {
    check(
        include_str!("units_cases/bound_tables_require_a_record_location.pass.rs"),
        include_str!("units_cases/bound_tables_require_a_record_location.fail.rs"),
    );
}

/// Admission pays for one element type even if the host offers other views.
#[test]
fn bound_table_reads_keep_the_paid_cell_type() {
    check(
        include_str!("units_cases/bound_table_reads_keep_the_paid_cell_type.pass.rs"),
        include_str!("units_cases/bound_table_reads_keep_the_paid_cell_type.fail.rs"),
    );
}

/// A provider can test its own extra view but cannot admit it for the core.
#[test]
fn hosts_cannot_rebind_a_paid_location() {
    check(
        include_str!("units_cases/hosts_cannot_rebind_a_paid_location.pass.rs"),
        include_str!("units_cases/hosts_cannot_rebind_a_paid_location.fail.rs"),
    );
}

/// A job reservation cannot issue a byte allocation request to the host.
#[test]
fn allocation_requires_bytes() {
    check(
        include_str!("units_cases/allocation_requires_bytes.pass.rs"),
        include_str!("units_cases/allocation_requires_bytes.fail.rs"),
    );
}

/// Swapping two accounts behind live guards would redirect their refunds.
#[test]
fn reservation_identity() {
    check(
        include_str!("units_cases/reservation_identity.pass.rs"),
        include_str!("units_cases/reservation_identity.fail.rs"),
    );
}

/// Setup must restore only the guest whose work allowance was saved.
#[test]
fn setup_identity() {
    check(
        include_str!("units_cases/setup_identity.pass.rs"),
        include_str!("units_cases/setup_identity.fail.rs"),
    );
}

/// Charging work never authorizes enabling overspend or waiving guest fuel.
#[test]
fn only_the_owner_can_change_fuel_modes() {
    check(
        include_str!("units_cases/only_the_owner_can_change_fuel_modes.pass.rs"),
        include_str!("units_cases/only_the_owner_can_change_fuel_modes.fail.rs"),
    );
    check(
        include_str!("units_cases/only_the_owner_can_change_fuel_modes.pass.rs"),
        include_str!("units_cases/only_the_owner_can_change_fuel_modes_2.fail.rs"),
    );
    check(
        include_str!("units_cases/only_the_owner_can_change_fuel_modes.pass.rs"),
        include_str!("units_cases/only_the_owner_can_change_fuel_modes_3.fail.rs"),
    );
}

/// Replacing the owner would invalidate its address even with the same policy.
#[test]
fn setup_permission_keeps_the_owner_borrowed() {
    check(
        include_str!("units_cases/setup_permission_keeps_the_owner_borrowed.pass.rs"),
        include_str!("units_cases/setup_permission_keeps_the_owner_borrowed.fail.rs"),
    );
}

/// A payer can check a meter but cannot bind its identity to another one.
#[test]
fn cannot_rebind_account() {
    check(
        include_str!("units_cases/cannot_rebind_account.pass.rs"),
        include_str!("units_cases/cannot_rebind_account.fail.rs"),
    );
}

/// A provider borrowing the live meter keeps its completion guard alive.
#[test]
fn metered_request_keeps_its_guard() {
    check(
        include_str!("units_cases/metered_request_keeps_its_guard.pass.rs"),
        include_str!("units_cases/metered_request_keeps_its_guard.fail.rs"),
    );
    check(
        include_str!("units_cases/metered_request_keeps_its_guard.pass.rs"),
        include_str!("units_cases/metered_request_keeps_its_guard_2.fail.rs"),
    );
}
