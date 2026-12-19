//! Only the owner of a fresh property list can publish its cursor.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

#[test]
fn builder_owns_heap_and_cursor() {
    check(
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor.pass.rs"),
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor.fail.rs"),
    );
    check(
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor.pass.rs"),
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor_2.fail.rs"),
    );
    check(
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor.pass.rs"),
        include_str!("builder_clients_cases/builder_owns_heap_and_cursor_3.fail.rs"),
    );
}

/// Rewinding a builder loses the position required to rejoin an
/// unfinished property list.
#[test]
fn collection_requires_the_builder_position() {
    check(
        include_str!("builder_clients_cases/collection_requires_the_builder_position.pass.rs"),
        include_str!("builder_clients_cases/collection_requires_the_builder_position.fail.rs"),
    );
}

/// A detached Reflect result cannot be retargeted to another array.
#[test]
fn published_key_array() {
    check(
        include_str!("builder_clients_cases/published_key_array.pass.rs"),
        include_str!("builder_clients_cases/published_key_array.fail.rs"),
    );
}

/// Only an append cursor can ask to resume building a list.
#[test]
fn unfinished_reply_keeps_the_append_position() {
    check(
        include_str!("builder_clients_cases/unfinished_reply_keeps_the_append_position.pass.rs"),
        include_str!("builder_clients_cases/unfinished_reply_keeps_the_append_position.fail.rs"),
    );
}
