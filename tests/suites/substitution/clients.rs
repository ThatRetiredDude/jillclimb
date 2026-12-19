//! Compile clients of the two replacement grammars.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Enabling `RegExp` captures in a plain string scan requires changing its consumer.
#[test]
fn plain_grammar_excludes_references() {
    check(
        include_str!("clients_cases/plain_grammar_excludes_references.pass.rs"),
        include_str!("clients_cases/plain_grammar_excludes_references.fail.rs"),
    );
}

/// The whole match and raw saved-pair indices cannot masquerade as group numbers.
#[test]
fn raw_index_cannot_name_a_group() {
    check(
        include_str!("clients_cases/raw_index_cannot_name_a_group.pass.rs"),
        include_str!("clients_cases/raw_index_cannot_name_a_group.fail.rs"),
    );
}
