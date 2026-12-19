#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A lookup must carry the opposite branch along with the latest string ID.
#[test]
fn lookup_requires_the_entire_root() {
    check(
        include_str!("clients_cases/lookup_requires_the_entire_root.pass.rs"),
        include_str!("clients_cases/lookup_requires_the_entire_root.fail.rs"),
    );
}

/// A published index cannot be inserted in place of a search vacancy.
#[test]
fn binding_requires_a_vacancy() {
    check(
        include_str!("clients_cases/binding_requires_a_vacancy.pass.rs"),
        include_str!("clients_cases/binding_requires_a_vacancy.fail.rs"),
    );
}

/// A search permits one insertion. Another spelling needs its own search.
#[test]
fn a_vacancy_can_be_bound_once() {
    check(
        include_str!("clients_cases/a_vacancy_can_be_bound_once.pass.rs"),
        include_str!("clients_cases/a_vacancy_can_be_bound_once.fail.rs"),
    );
}

/// An optional read cannot distinguish a rolled-back child from corrupt storage.
#[test]
fn searching_requires_explicit_row_state() {
    check(
        include_str!("clients_cases/searching_requires_explicit_row_state.pass.rs"),
        include_str!("clients_cases/searching_requires_explicit_row_state.fail.rs"),
    );
}
