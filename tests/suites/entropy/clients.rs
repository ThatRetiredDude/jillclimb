//! Verify the capability surface of external generic clients.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The compiler cannot request entropy through its storage bounds.
#[test]
fn compiler_has_no_entropy() {
    check(
        "use jillclimb_interpreter::{Entropy, ParseHost};
         pub fn request<H: Entropy>(host: &H) { let _ = host.random_bits(); }",
        "H: Entropy>(host: &H) { let _ = host.random_bits()",
        "H: ParseHost>(host: &H) { let _ = host.random_bits()",
        "E0599",
    );
}

/// A provider cannot reach clock services through the entropy trait.
#[test]
fn entropy_has_no_clock() {
    check(
        "use jillclimb_interpreter::Entropy;
         pub fn request<H: Entropy>(host: &H) { let _ = host.random_bits(); }",
        "host.random_bits()",
        "host.utc_millis()",
        "E0599",
    );
}
