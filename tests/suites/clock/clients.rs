//! Compile valid external clients and reject unwanted clock authority.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// The compiler's storage interface cannot read a clock.
#[test]
fn compiler_has_no_clock() {
    check(
        "use jillclimb_interpreter::{Clock, ParseHost};
         pub fn request<H: Clock>(host: &H) { let _ = host.utc_millis(); }",
        "H: Clock>(host: &H) { let _ = host.utc_millis()",
        "H: ParseHost>(host: &H) { let _ = host.utc_millis()",
        "E0599",
    );
}

/// A time source need not implement any random number generator.
#[test]
fn clock_has_no_entropy() {
    check(
        "use jillclimb_interpreter::Clock;
         pub fn request<H: Clock>(host: &H) { let _ = host.utc_millis(); }",
        "host.utc_millis()",
        "host.random_bits()",
        "E0599",
    );
}
