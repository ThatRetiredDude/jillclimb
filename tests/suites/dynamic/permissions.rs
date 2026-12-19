//! Guest compilation grants are independent of source storage and realm grants.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Guest compilation requires its own provider even when a host supplies
/// temporary source storage. The permission check needs no storage service.
#[test]
fn storage_has_no_grant() {
    check(
        include_str!("permissions_cases/storage_has_no_grant.pass.rs"),
        include_str!("permissions_cases/storage_has_no_grant.fail.rs"),
    );
}

/// A selector supplies exactly the named capability. An existing realm
/// provider with a similar boolean predicate cannot authorize eval.
#[test]
fn permissions_are_distinct() {
    check(
        include_str!("permissions_cases/permissions_are_distinct.pass.rs"),
        include_str!("permissions_cases/permissions_are_distinct.fail.rs"),
    );
}

/// Source and image requests both produce bytes. Neither provider trait
/// can stand in for the other, and each request future must be Send.
#[test]
fn buffers_have_distinct_purposes() {
    check(
        include_str!("permissions_cases/buffers_have_distinct_purposes.pass.rs"),
        include_str!("permissions_cases/buffers_have_distinct_purposes.fail.rs"),
    );
    check(
        include_str!("permissions_cases/buffers_have_distinct_purposes.pass.rs"),
        include_str!("permissions_cases/buffers_have_distinct_purposes_2.fail.rs"),
    );
}
