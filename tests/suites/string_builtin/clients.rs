//! Numeric operand identity belongs to one funded view of the heap.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A call that can replace the heap must retire the conversion cache first.
#[test]
fn conversion_borrows_one_heap() {
    check(
        include_str!("clients_cases/conversion_borrows_one_heap.pass.rs"),
        include_str!("clients_cases/conversion_borrows_one_heap.fail.rs"),
    );
}

/// The checked budget remains exclusively borrowed until the cache retires.
#[test]
fn conversion_borrows_one_budget() {
    check(
        include_str!("clients_cases/conversion_borrows_one_heap.pass.rs"),
        include_str!("clients_cases/conversion_borrows_one_budget.fail.rs"),
    );
}
