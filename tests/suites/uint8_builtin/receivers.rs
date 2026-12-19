//! A codec must require write permission before it can suspend for options.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither an object ID nor a checked `Uint8Array` brand authorizes decoding
/// into the view. Only the backing check can issue a writable receiver.
#[test]
fn codec_write_permission() {
    check(
        include_str!("receivers_cases/codec_write_permission.pass.rs"),
        include_str!("receivers_cases/codec_write_permission.fail.rs"),
    );
    check(
        include_str!("receivers_cases/codec_write_permission.pass.rs"),
        include_str!("receivers_cases/codec_write_permission_2.fail.rs"),
    );
    check(
        include_str!("receivers_cases/codec_write_permission.pass.rs"),
        include_str!("receivers_cases/codec_write_permission_3.fail.rs"),
    );
}

/// The setter cannot expose a replay plan, replace its issuing state, or
/// publish a summary before the destination accepts the bytes.
#[test]
fn heap_input() {
    check(
        include_str!("receivers_cases/heap_input.pass.rs"),
        include_str!("receivers_cases/heap_input.fail.rs"),
    );
    check(
        include_str!("receivers_cases/heap_input.pass.rs"),
        include_str!("receivers_cases/heap_input_2.fail.rs"),
    );
    check(
        include_str!("receivers_cases/heap_input.pass.rs"),
        include_str!("receivers_cases/heap_input_3.fail.rs"),
    );
    check(
        include_str!("receivers_cases/heap_input.pass.rs"),
        include_str!("receivers_cases/heap_input_4.fail.rs"),
    );
}

/// A getter's saved state and heap identity are inseparable until re-entry.
#[test]
fn getter_requires_its_heap() {
    check(
        include_str!("receivers_cases/getter_requires_its_heap.pass.rs"),
        include_str!("receivers_cases/getter_requires_its_heap.fail.rs"),
    );
    check(
        include_str!("receivers_cases/getter_requires_its_heap.pass.rs"),
        include_str!("receivers_cases/getter_requires_its_heap_2.fail.rs"),
    );
}
