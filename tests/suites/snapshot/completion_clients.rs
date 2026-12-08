//! External clients of the metered snapshot completion handle.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

const FINISH: &str = "use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder,Reader};
pub fn finish<H:Host,R:Reader>(decoder:Decoder<'_,H,R>) {
    let _ = decoder.finish_with(|done| {
        let _ = done.origin();
        let mut work = done.into_traversal();
        let _ = work.spend(1);
        Ok(())
    });
}";

/// The final installation step retains the meter but cannot read fields.
#[test]
fn completion_cannot_read() {
    check(FINISH, "done.origin()", "done.u32()", "E0599");
}

/// Giving the meter to the validator consumes the completion handle.
#[test]
fn completion_cannot_be_reused() {
    check(
        FINISH,
        "let _ = work.spend(1);",
        "let _ = work.spend(1); let _ = done.into_traversal();",
        "E0382",
    );
}

/// An ordinary scan cannot start installation before the end of input.
#[test]
fn traversal_cannot_prove_completion() {
    check(
        FINISH,
        "let _ = work.spend(1);",
        "let _: jillclimb_snapshot::Completion<'_, H> = work;",
        "E0308",
    );
}

/// A completion cannot survive the callback that lends its work meter.
#[test]
fn completion_cannot_escape() {
    let scoped = "use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
pub fn finish<H: Host, R: Reader>(input: Decoder<'_, H, R>) {
    let mut saved = None;
    let _ = input.finish_with(|done| { saved = Some(done.origin()); Ok(()) });
    let _ = saved;
}";
    check(
        scoped,
        "saved = Some(done.origin())",
        "saved = Some(done)",
        "E0521",
    );
}
