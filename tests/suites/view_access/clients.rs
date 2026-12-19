//! Compile-time limits on integer-indexed property queries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Computing element attributes needs neither bytes nor an integer store.
#[test]
fn bounds_cannot_materialize_an_element() {
    check(
        include_str!("clients_cases/bounds_cannot_materialize_an_element.pass.rs"),
        include_str!("clients_cases/bounds_cannot_materialize_an_element.fail.rs"),
    );
    check(
        include_str!("clients_cases/bounds_cannot_materialize_an_element.pass.rs"),
        include_str!("clients_cases/bounds_cannot_materialize_an_element_2.fail.rs"),
    );
}

/// The result of an attributes query carries no data value.
#[test]
fn data_attributes_have_no_value() {
    check(
        include_str!("clients_cases/data_attributes_have_no_value.pass.rs"),
        include_str!("clients_cases/data_attributes_have_no_value.fail.rs"),
    );
}

/// An integer-indexed assignment must check every destination store.
#[test]
fn a_heap_alone_cannot_admit_a_reply() {
    check(
        include_str!("clients_cases/a_heap_alone_cannot_admit_a_reply.pass.rs"),
        include_str!("clients_cases/a_heap_alone_cannot_admit_a_reply.fail.rs"),
    );
}

/// An array builder cannot overlap the output ranges or replay a cursor.
#[test]
fn view_keys_have_one_owner() {
    check(
        include_str!("clients_cases/view_keys_have_one_owner.pass.rs"),
        include_str!("clients_cases/view_keys_have_one_owner.fail.rs"),
    );
    check(
        include_str!("clients_cases/view_keys_have_one_owner.pass.rs"),
        include_str!("clients_cases/view_keys_have_one_owner_2.fail.rs"),
    );
}

/// The last virtual key read must precede detachment of the measured buffer.
#[test]
fn virtual_keys_borrow_the_buffer_table() {
    check(
        include_str!("clients_cases/virtual_keys_borrow_the_buffer_table.pass.rs"),
        include_str!("clients_cases/virtual_keys_borrow_the_buffer_table.fail.rs"),
    );
}
