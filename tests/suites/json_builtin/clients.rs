//! Scratch records encode the conversion and traversal decisions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An opened container always has an initialized cursor.
#[test]
fn children() {
    check(
        include_str!("clients_cases/children.pass.rs"),
        include_str!("clients_cases/children.fail.rs"),
    );
}

/// Revivers cannot redirect the search to an earlier duplicate token.
#[test]
fn duplicate_names() {
    check(
        include_str!("clients_cases/duplicate_names.pass.rs"),
        include_str!("clients_cases/duplicate_names.fail.rs"),
    );
}

/// A child cannot be attached twice to form a self-link.
#[test]
fn attach_once() {
    check(
        include_str!("clients_cases/attach_once.pass.rs"),
        include_str!("clients_cases/attach_once.fail.rs"),
    );
}

/// The next duplicate cannot overtake a pending child.
#[test]
fn source_order() {
    check(
        include_str!("clients_cases/source_order.pass.rs"),
        include_str!("clients_cases/source_order.fail.rs"),
    );
}

/// Scratch cannot be replaced between parsing and materialization.
#[test]
fn parsed_scratch() {
    check(
        include_str!("clients_cases/parsed_scratch.pass.rs"),
        include_str!("clients_cases/parsed_scratch.fail.rs"),
    );
}

/// Even an equally long replacement must pass depth admission.
#[test]
fn measured_input() {
    check(
        include_str!("clients_cases/measured_input.pass.rs"),
        include_str!("clients_cases/measured_input.fail.rs"),
    );
}

/// Scoped JSON scratch cannot move out of the scope that will refund it.
#[test]
fn scratch_cannot_change_owners() {
    check(
        include_str!("clients_cases/scratch_cannot_change_owners.pass.rs"),
        include_str!("clients_cases/scratch_cannot_change_owners.fail.rs"),
    );
}

/// Source spelling and the value admitted for it stay paired.
#[test]
fn immutable_source_value() {
    check(
        include_str!("clients_cases/immutable_source_value.pass.rs"),
        include_str!("clients_cases/immutable_source_value.fail.rs"),
    );
}

/// A caller cannot choose a rollback point inside an enclosing JSON call.
#[test]
fn rollback_point() {
    check(
        include_str!("clients_cases/rollback_point.pass.rs"),
        include_str!("clients_cases/rollback_point.fail.rs"),
    );
}

/// Numeric offsets cannot stand in for a finished document.
#[test]
fn document_identity() {
    check(
        include_str!("clients_cases/document_identity.pass.rs"),
        include_str!("clients_cases/document_identity.fail.rs"),
    );
    check(
        include_str!("clients_cases/document_identity.pass.rs"),
        include_str!("clients_cases/document_identity_2.fail.rs"),
    );
}

/// Changing a suspended enumeration's holder requires a fresh ticket.
#[test]
fn enumeration_holder() {
    check(
        include_str!("clients_cases/enumeration_holder.pass.rs"),
        include_str!("clients_cases/enumeration_holder.fail.rs"),
    );
}

/// The topmost scratch row alone does not authorize its removal.
#[test]
fn serializer_reply() {
    check(
        include_str!("clients_cases/serializer_reply.pass.rs"),
        include_str!("clients_cases/serializer_reply.fail.rs"),
    );
}

/// Readback of a saved serializer or reviver cannot issue a second row.
#[test]
fn no_record_replay() {
    check(
        include_str!("clients_cases/no_record_replay.pass.rs"),
        include_str!("clients_cases/no_record_replay.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_record_replay.pass.rs"),
        include_str!("clients_cases/no_record_replay_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_record_replay.pass.rs"),
        include_str!("clients_cases/no_record_replay_3.fail.rs"),
    );
    check(
        include_str!("clients_cases/no_record_replay.pass.rs"),
        include_str!("clients_cases/no_record_replay_4.fail.rs"),
    );
}

/// A positional limb view cannot attest who funded the JSON input.
#[test]
fn integer_payer() {
    check(
        include_str!("clients_cases/integer_payer.pass.rs"),
        include_str!("clients_cases/integer_payer.fail.rs"),
    );
}

/// Suspending a checked guard cannot redirect its callback to a peer heap.
#[test]
fn callback_owner() {
    check(
        include_str!("clients_cases/callback_owner.pass.rs"),
        include_str!("clients_cases/callback_owner.fail.rs"),
    );
}

/// A reviver frame cannot point back at the first parsed row as its parent.
#[test]
fn nonzero_parent() {
    check(
        include_str!("clients_cases/nonzero_parent.pass.rs"),
        include_str!("clients_cases/nonzero_parent.fail.rs"),
    );
}

/// Raw offsets cannot be inserted as compact output frame links.
#[test]
fn checked_frame_index() {
    check(
        include_str!("clients_cases/checked_frame_index.pass.rs"),
        include_str!("clients_cases/checked_frame_index.fail.rs"),
    );
}

/// Output frames cannot be marked empty independently of emitted members.
#[test]
fn no_populated_flag() {
    check(
        include_str!("clients_cases/no_populated_flag.pass.rs"),
        include_str!("clients_cases/no_populated_flag.fail.rs"),
    );
}

/// Only a frame that advanced past a property can supply its ordinal.
#[test]
fn checked_property_ordinal() {
    check(
        include_str!("clients_cases/checked_property_ordinal.pass.rs"),
        include_str!("clients_cases/checked_property_ordinal.fail.rs"),
    );
}

/// A primitive conversion reply cannot replace the reviver or stringify arguments.
#[test]
fn reply_cannot_supply_another_call() {
    check(
        include_str!("clients_cases/reply_cannot_supply_another_call.pass.rs"),
        include_str!("clients_cases/reply_cannot_supply_another_call.fail.rs"),
    );
}

/// The root parse token at offset zero cannot be a parent reviver frame.
#[test]
fn visit_links() {
    check(
        include_str!("clients_cases/visit_links.pass.rs"),
        include_str!("clients_cases/visit_links.fail.rs"),
    );
}

/// Suspending an invocation consumes the authority to edit its rows.
#[test]
fn consumes_guard() {
    check(
        include_str!("clients_cases/consumes_guard.pass.rs"),
        include_str!("clients_cases/consumes_guard.fail.rs"),
    );
}

/// A slot alone cannot determine which parent cursor to resume.
#[test]
fn checked_ancestor() {
    check(
        include_str!("clients_cases/checked_ancestor.pass.rs"),
        include_str!("clients_cases/checked_ancestor.fail.rs"),
    );
}

/// A part cannot request a delimiter that disagrees with previous output.
#[test]
fn no_comma_flag() {
    check(
        include_str!("clients_cases/no_comma_flag.pass.rs"),
        include_str!("clients_cases/no_comma_flag.fail.rs"),
    );
}

/// A copied parent cannot be stamped as an ordinary visit in another workspace.
#[test]
fn parked_parent() {
    check(
        include_str!("clients_cases/parked_parent.pass.rs"),
        include_str!("clients_cases/parked_parent.fail.rs"),
    );
}

/// A reviver cannot pair its scratch with another call's heap and payer.
#[test]
fn reviver_guard() {
    check(
        include_str!("clients_cases/reviver_guard.pass.rs"),
        include_str!("clients_cases/reviver_guard.fail.rs"),
    );
}

/// A stringifier cannot pop a walk on behalf of another heap and payer.
#[test]
fn stringify_guard() {
    check(
        include_str!("clients_cases/stringify_guard.pass.rs"),
        include_str!("clients_cases/stringify_guard.fail.rs"),
    );
}

/// A first reviver visit also needs the transaction of its guard.
#[test]
fn reviver_batch() {
    check(
        include_str!("clients_cases/reviver_batch.pass.rs"),
        include_str!("clients_cases/reviver_batch.fail.rs"),
    );
}

/// A caller cannot attach arbitrary trie links or substitute a key's spelling.
#[test]
fn private_replacer_links() {
    check(
        include_str!("clients_cases/private_replacer_links.pass.rs"),
        include_str!("clients_cases/private_replacer_links.fail.rs"),
    );
}

/// A replacer insertion cannot redirect the active list to an empty suffix.
#[test]
fn whole_replacer_list() {
    check(
        include_str!("clients_cases/whole_replacer_list.pass.rs"),
        include_str!("clients_cases/whole_replacer_list.fail.rs"),
    );
}
