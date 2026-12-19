//! Synchronous collation scans use bounded errors.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Measuring scratch and comparing text both exclude arbitrary host errors.
#[test]
fn scans_exclude_host_payloads() {
    check(
        include_str!("clients_cases/scans_exclude_host_payloads.pass.rs"),
        include_str!("clients_cases/scans_exclude_host_payloads.fail.rs"),
    );
    check(
        include_str!("clients_cases/scans_exclude_host_payloads_2.pass.rs"),
        include_str!("clients_cases/scans_exclude_host_payloads_2.fail.rs"),
    );
}
