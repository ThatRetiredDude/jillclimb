//! A saved key list is inspectable but cannot replace a live iterator.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

#[test]
fn private_links() {
    check(
        include_str!("iterator_clients_cases/private_links.pass.rs"),
        include_str!("iterator_clients_cases/private_links.fail.rs"),
    );
    check(
        include_str!("iterator_clients_cases/private_links.pass.rs"),
        include_str!("iterator_clients_cases/private_links_2.fail.rs"),
    );
    check(
        include_str!("iterator_clients_cases/private_links.pass.rs"),
        include_str!("iterator_clients_cases/private_links_3.fail.rs"),
    );
}

/// An admitted step cannot charge exhaustion to a different meter.
#[test]
fn borrowed_payer() {
    check(
        include_str!("iterator_clients_cases/private_links.pass.rs"),
        include_str!("iterator_clients_cases/borrowed_payer.fail.rs"),
    );
    // Descriptor reads must not expose a replaceable meter.
    check(
        include_str!("iterator_clients_cases/private_links.pass.rs"),
        include_str!("iterator_clients_cases/borrowed_payer_2.fail.rs"),
    );
}

/// An unfinished queue cannot publish, even after dropping a pending capture.
#[test]
fn sealed_queue() {
    check(
        include_str!("iterator_clients_cases/sealed_queue.pass.rs"),
        include_str!("iterator_clients_cases/sealed_queue.fail.rs"),
    );
    check(
        include_str!("iterator_clients_cases/sealed_queue_2.pass.rs"),
        include_str!("iterator_clients_cases/sealed_queue_2.fail.rs"),
    );
}
