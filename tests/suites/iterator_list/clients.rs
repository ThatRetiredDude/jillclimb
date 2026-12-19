//! External clients cannot adopt or repurpose list collectors.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A detached record may contain a next method from another heap.
#[test]
fn acquisition_must_use_the_collecting_heap() {
    check(
        include_str!("clients_cases/acquisition_must_use_the_collecting_heap.pass.rs"),
        include_str!("clients_cases/acquisition_must_use_the_collecting_heap.fail.rs"),
    );
}

/// Only Iterator.toArray may allocate and publish the final Array.
#[test]
fn collection_is_not_array_completion() {
    check(
        include_str!("clients_cases/collection_is_not_array_completion.pass.rs"),
        include_str!("clients_cases/collection_is_not_array_completion.fail.rs"),
    );
}
