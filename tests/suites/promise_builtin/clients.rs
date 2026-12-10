//! Promise callback identity is immutable.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An element exposes its current identity without mutable access to it.
#[test]
fn cannot_reassign_an_issued_identity() {
    check(
        "pub fn identity(item: &mut jillclimb_promise_elements::Element) {
            let _ = item.id();
        }",
        "let _ = item.id()",
        "item.id = item.id()",
        "E0616",
    );
}
