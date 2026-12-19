//! Callers preparing a bound argument window.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Even identical object indices cannot switch the heap between passes.
#[test]
fn bound_heap() {
    check(
        include_str!("bound_clients_cases/bound_heap.pass.rs"),
        include_str!("bound_clients_cases/bound_heap.fail.rs"),
    );
    check(
        include_str!("bound_clients_cases/bound_heap.pass.rs"),
        include_str!("bound_clients_cases/bound_heap_2.fail.rs"),
    );
}

/// A chain cannot skip its inner captures by changing the resolved callee.
#[test]
fn bound_header() {
    check(
        include_str!("bound_clients_cases/bound_heap.pass.rs"),
        include_str!("bound_clients_cases/bound_header.fail.rs"),
    );
    check(
        include_str!("bound_clients_cases/bound_heap.pass.rs"),
        include_str!("bound_clients_cases/bound_header_2.fail.rs"),
    );
}
