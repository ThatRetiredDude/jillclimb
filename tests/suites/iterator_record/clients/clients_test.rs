//! External clients of the suspended iterator protocol.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A pending next call cannot stand in for a close continuation.
#[test]
fn next_is_not_a_close() {
    check(
        "use jillclimb_iterator_record::{Await, Closing};
        pub fn select(active: Closing) -> Closing {
            active
        }",
        "    active",
        "    Await::Next.resume()",
        "E0308",
    );
}

/// A caller cannot overwrite the guest completion that determines close precedence.
#[test]
fn pending_completion_is_private() {
    check(
        "pub fn visit(mut close: jillclimb_iterator_record::Closing) {
            let _ = &mut close;
        }",
        "&mut close;",
        "&mut close.original;",
        "E0616",
    );
}
