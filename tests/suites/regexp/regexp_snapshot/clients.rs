//! A failed or skipped parse cannot publish its provisional cache entry.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A cache miss cannot be passed off as a successful parse.
#[test]
fn pending_is_not_checked() {
    check(
        include_str!("clients_cases/pending_is_not_checked.pass.rs"),
        include_str!("clients_cases/pending_is_not_checked.fail.rs"),
    );
}

/// A caller cannot extract the proposed bit or substitute a different spelling.
#[test]
fn unpublished_cache_is_private() {
    check(
        include_str!("clients_cases/unpublished_cache_is_private.pass.rs"),
        include_str!("clients_cases/unpublished_cache_is_private.fail.rs"),
    );
    check(
        include_str!("clients_cases/unpublished_cache_is_private.pass.rs"),
        include_str!("clients_cases/unpublished_cache_is_private_2.fail.rs"),
    );
}

/// A successful parse cannot be redirected to a different cache.
#[test]
fn publication_has_no_destination_argument() {
    check(
        include_str!("clients_cases/publication_has_no_destination_argument.pass.rs"),
        include_str!("clients_cases/publication_has_no_destination_argument.fail.rs"),
    );
}

/// The live check already holds the only write access to its cache slot.
#[test]
fn pending_excludes_a_second_writer() {
    check(
        include_str!("clients_cases/pending_excludes_a_second_writer.pass.rs"),
        include_str!("clients_cases/pending_excludes_a_second_writer.fail.rs"),
    );
}
