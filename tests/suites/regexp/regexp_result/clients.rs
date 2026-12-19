//! Match offsets may only be published against the subject of the search.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Neither a second subject nor the pattern of another search can be
/// supplied to the result writer, even when lengths and group counts agree.
#[test]
fn fixed_subject_and_pattern() {
    check(
        include_str!("clients_cases/fixed_subject_and_pattern.pass.rs"),
        include_str!("clients_cases/fixed_subject_and_pattern.fail.rs"),
    );
    check(
        include_str!("clients_cases/fixed_subject_and_pattern.pass.rs"),
        include_str!("clients_cases/fixed_subject_and_pattern_2.fail.rs"),
    );
}

/// The search borrows both the heap containing the input and the scratch
/// containing the capture ranges until the result is staged.
#[test]
fn live_offsets_borrow_the_search() {
    check(
        include_str!("clients_cases/live_offsets_borrow_the_search.pass.rs"),
        include_str!("clients_cases/live_offsets_borrow_the_search.fail.rs"),
    );
    check(
        include_str!("clients_cases/live_offsets_borrow_the_search.pass.rs"),
        include_str!("clients_cases/live_offsets_borrow_the_search_2.fail.rs"),
    );
}

/// The caller cannot redirect `lastIndex` to another property, omit the
/// required write, or supply history from another successful match.
#[test]
fn publish_only_the_staged_effects() {
    check(
        include_str!("clients_cases/publish_only_the_staged_effects.pass.rs"),
        include_str!("clients_cases/publish_only_the_staged_effects.fail.rs"),
    );
    check(
        include_str!("clients_cases/publish_only_the_staged_effects.pass.rs"),
        include_str!("clients_cases/publish_only_the_staged_effects_2.fail.rs"),
    );
    check(
        include_str!("clients_cases/publish_only_the_staged_effects.pass.rs"),
        include_str!("clients_cases/publish_only_the_staged_effects_3.fail.rs"),
    );
}

/// Abandon the writer before retrying an array on the same heap.
#[test]
fn exclusive_list_writer() {
    check(
        include_str!("clients_cases/exclusive_list_writer.pass.rs"),
        include_str!("clients_cases/exclusive_list_writer.fail.rs"),
    );
    check(
        include_str!("clients_cases/exclusive_list_writer.pass.rs"),
        include_str!("clients_cases/exclusive_list_writer_2.fail.rs"),
    );
}

/// A detached property read cannot authorize a staged index write.
#[test]
fn detached_index() {
    check(
        include_str!("clients_cases/detached_index.pass.rs"),
        include_str!("clients_cases/detached_index.fail.rs"),
    );
}
