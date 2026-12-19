//! Tagged template lookup uses the code retained by this heap.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A separate verified image cannot supply the strings for a retained site.
#[test]
fn no_independent_site_image() {
    check(
        include_str!("clients_cases/no_independent_site_image.pass.rs"),
        include_str!("clients_cases/no_independent_site_image.fail.rs"),
    );
}
