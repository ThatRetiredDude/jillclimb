//! Guest replies across a suspended builtin call.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A reply cannot replace the original arguments with another call of the same arity.
#[test]
fn frame_metadata_is_not_a_reply() {
    check(
        include_str!("clients_cases/frame_metadata_is_not_a_reply.pass.rs"),
        include_str!("clients_cases/frame_metadata_is_not_a_reply.fail.rs"),
    );
}

/// Saving a continuation on the VM stack does not permit arbitrary slices on re-entry.
#[test]
fn only_stack_slots_can_resume_a_parked_call() {
    check(
        include_str!("clients_cases/only_stack_slots_can_resume_a_parked_call.pass.rs"),
        include_str!("clients_cases/only_stack_slots_can_resume_a_parked_call.fail.rs"),
    );
}

/// A direct call cannot erase its argument borrow without a stack window.
#[test]
fn park_needs_live_slots() {
    check(
        include_str!("clients_cases/park_needs_live_slots.pass.rs"),
        include_str!("clients_cases/park_needs_live_slots.fail.rs"),
    );
}

/// Checking ownership cannot reconstruct the saved conversion or its values.
#[test]
fn owner_cannot_replace_conversion() {
    check(
        include_str!("clients_cases/owner_cannot_replace_conversion.pass.rs"),
        include_str!("clients_cases/owner_cannot_replace_conversion.fail.rs"),
    );
}
