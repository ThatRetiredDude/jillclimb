//! Admission of a detached proxy own-key reply.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Dropping the unpolled future finishes the original turn.
#[test]
fn consumes_reply() {
    check(
        include_str!("clients_cases/consumes_reply.pass.rs"),
        include_str!("clients_cases/consumes_reply.fail.rs"),
    );
}

/// Even before constructing the future, admission holds the issuing heap.
#[test]
fn owns_issuing_heap() {
    check(
        include_str!("clients_cases/consumes_reply.pass.rs"),
        include_str!("clients_cases/owns_issuing_heap.fail.rs"),
    );
    check(
        include_str!("clients_cases/consumes_reply.pass.rs"),
        include_str!("clients_cases/owns_issuing_heap_2.fail.rs"),
    );
}
