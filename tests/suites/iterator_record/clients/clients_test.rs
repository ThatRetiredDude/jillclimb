//! External clients of the suspended iterator protocol.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A pending next call cannot stand in for a close continuation.
#[test]
fn next_is_not_a_close() {
    check(
        include_str!("clients_test_cases/next_is_not_a_close.pass.rs"),
        include_str!("clients_test_cases/next_is_not_a_close.fail.rs"),
    );
}

/// A caller cannot overwrite the guest completion that determines close precedence.
#[test]
fn pending_completion_is_private() {
    check(
        include_str!("clients_test_cases/pending_completion_is_private.pass.rs"),
        include_str!("clients_test_cases/pending_completion_is_private.fail.rs"),
    );
}

/// A flatMap can only yield with a live inner iterator.
#[test]
fn suspended_flat_map_retains_inner() {
    check(
        include_str!("clients_test_cases/suspended_flat_map_retains_inner.pass.rs"),
        include_str!("clients_test_cases/suspended_flat_map_retains_inner.fail.rs"),
    );
}

/// Unchecked callback indices cannot cross a yield boundary.
#[test]
fn yielded_callback_requires_advanced_index() {
    check(
        include_str!("clients_test_cases/yielded_callback_requires_advanced_index.pass.rs"),
        include_str!("clients_test_cases/yielded_callback_requires_advanced_index.fail.rs"),
    );
}

/// An initial take limit can be one larger than a yielded remainder.
#[test]
fn yielded_take_requires_decrement() {
    check(
        include_str!("clients_test_cases/yielded_take_requires_decrement.pass.rs"),
        include_str!("clients_test_cases/yielded_take_requires_decrement.fail.rs"),
    );
}

/// A close call cannot get back into the general iterator progress channel.
#[test]
fn close_is_not_a_read() {
    check(
        include_str!("clients_test_cases/close_is_not_a_read.pass.rs"),
        include_str!("clients_test_cases/close_is_not_a_read.fail.rs"),
    );
}

/// A getter used to acquire next cannot be installed as a pending item.
#[test]
fn opening_is_not_a_read() {
    check(
        include_str!("clients_test_cases/opening_is_not_a_read.pass.rs"),
        include_str!("clients_test_cases/opening_is_not_a_read.fail.rs"),
    );
}

/// Exhaustion requires an opened iterator. Acquisition cannot produce it.
#[test]
fn opening_cannot_report_done() {
    check(
        include_str!("clients_test_cases/opening_cannot_report_done.pass.rs"),
        include_str!("clients_test_cases/opening_cannot_report_done.fail.rs"),
    );
}

/// A parked array copy cannot discard the previously captured next method.
#[test]
fn parked_iterator_requires_next() {
    check(
        include_str!("clients_test_cases/parked_iterator_requires_next.pass.rs"),
        include_str!("clients_test_cases/parked_iterator_requires_next.fail.rs"),
    );
}

/// Changing the index requires checking the copy's input and phase again.
#[test]
fn parked_index_is_private() {
    check(
        include_str!("clients_test_cases/parked_index_is_private.pass.rs"),
        include_str!("clients_test_cases/parked_index_is_private.fail.rs"),
    );
}

/// The async copy cannot park a close carrying a normal completion.
#[test]
fn parked_close_is_abrupt() {
    check(
        include_str!("clients_test_cases/parked_close_is_abrupt.pass.rs"),
        include_str!("clients_test_cases/parked_close_is_abrupt.fail.rs"),
    );
}

/// Async factory phases cannot stand in for heap-bound synchronous replies.
#[test]
fn factory_callback_requires_sync_owner() {
    check(
        include_str!("clients_test_cases/factory_callback_requires_sync_owner.pass.rs"),
        include_str!("clients_test_cases/factory_callback_requires_sync_owner.fail.rs"),
    );
}

/// A detached synchronous callback cannot bypass heap admission via proceed.
#[test]
fn factory_callback_owns_its_phase() {
    check(
        include_str!("clients_test_cases/factory_callback_owns_its_phase.pass.rs"),
        include_str!("clients_test_cases/factory_callback_owns_its_phase.fail.rs"),
    );
}

/// Parking the factory cannot detach the copy from its promise owner.
#[test]
fn parked_factory_keeps_output() {
    check(
        include_str!("clients_test_cases/parked_factory_keeps_output.pass.rs"),
        include_str!("clients_test_cases/parked_factory_keeps_output.fail.rs"),
    );
}

/// Decoded slot numbers alone cannot construct a resumed async copy.
#[test]
fn restored_factory_requires_output() {
    check(
        include_str!("clients_test_cases/restored_factory_requires_output.pass.rs"),
        include_str!("clients_test_cases/restored_factory_requires_output.fail.rs"),
    );
}

/// Copying a dispatch keeps its owner and the entire suspended call together.
#[test]
fn dispatch_owner_cannot_be_replaced() {
    check(
        include_str!("clients_test_cases/dispatch_owner_cannot_be_replaced.pass.rs"),
        include_str!("clients_test_cases/dispatch_owner_cannot_be_replaced.fail.rs"),
    );
}

/// A protocol failure cannot carry a rejected operand into its diagnostic.
#[test]
fn rejection_has_no_operand() {
    check(
        include_str!("clients_test_cases/rejection_has_no_operand.pass.rs"),
        include_str!("clients_test_cases/rejection_has_no_operand.fail.rs"),
    );
}
