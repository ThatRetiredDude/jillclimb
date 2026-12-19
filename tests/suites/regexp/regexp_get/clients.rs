//! A native flag spelling retains the heap that gave its string index meaning.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The issuing heap cannot be replaced until the last read of the capture.
#[test]
fn flags_prevent_heap_replacement() {
    check(
        include_str!("clients_cases/flags_prevent_heap_replacement.pass.rs"),
        include_str!("clients_cases/flags_prevent_heap_replacement.fail.rs"),
    );
    // A collection may renumber the stored string. Start it after the
    // last read, never between the capture and its use.
    check(
        include_str!("clients_cases/flags_prevent_heap_replacement_2.pass.rs"),
        include_str!("clients_cases/flags_prevent_heap_replacement_2.fail.rs"),
    );
}
