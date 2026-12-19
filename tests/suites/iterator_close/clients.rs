//! A native close cannot rewind or replay the outstanding calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A close has one owner and advances through the list in reverse order.
#[test]
fn close_cannot_rewind() {
    check(
        include_str!("clients_cases/close_cannot_rewind.pass.rs"),
        include_str!("clients_cases/close_cannot_rewind.fail.rs"),
    );
    check(
        include_str!("clients_cases/close_cannot_rewind.pass.rs"),
        include_str!("clients_cases/close_cannot_rewind_2.fail.rs"),
    );
}

/// Row lookup can read the issuing heap but cannot mutate it mid-close.
#[test]
fn row_lookup_only_borrows_the_heap() {
    check(
        include_str!("clients_cases/row_lookup_only_borrows_the_heap.pass.rs"),
        include_str!("clients_cases/row_lookup_only_borrows_the_heap.fail.rs"),
    );
}
