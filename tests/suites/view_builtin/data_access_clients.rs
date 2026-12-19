//! Compile-time checks for `DataView` setters.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A getter cannot write or manufacture a setter. The setter constructor
/// must check backing mutability before converting the offset or value.
#[test]
fn getter_cannot_authorize_write() {
    check(
        include_str!("data_access_clients_cases/getter_cannot_authorize_write.pass.rs"),
        include_str!("data_access_clients_cases/getter_cannot_authorize_write.fail.rs"),
    );
    check(
        include_str!("data_access_clients_cases/getter_cannot_authorize_write.pass.rs"),
        include_str!("data_access_clients_cases/getter_cannot_authorize_write_2.fail.rs"),
    );
}
