//! Promise callback identity and reaction registration.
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

/// A missing handler always has a callback to forward the settlement to.
#[test]
fn forwarding_requires_a_result_capability() {
    check(
        "use jillclimb_jobs::{Callbacks, Reactions};
         pub fn forward(callbacks: Callbacks) -> Reactions {
             Reactions::Then { fulfilled: None, rejected: None, capability: callbacks }
         }",
        "capability: callbacks",
        "capability: None",
        "E0308",
    );
}

/// Await supplies no result capability, so both settlement paths need a handler.
#[test]
fn awaiting_requires_both_handlers() {
    let client = "use jillclimb_jobs::Reactions;
        use jillclimb_value::ObjectId;
        pub fn suspend(ok: ObjectId, error: ObjectId) -> Reactions {
            Reactions::Await { fulfilled: ok, rejected: error }
        }";
    check(client, "fulfilled: ok", "fulfilled: None", "E0308");
    check(client, "rejected: error", "rejected: None", "E0308");
}

/// A bytecode slot can name generated or adapter code. Only a resolved
/// script or module can become the source of a job.
#[test]
fn job_context_rejects_unchecked_program_slots() {
    check(
        "use jillclimb_jobs::JobContext;
         use jillclimb_programs::ScriptOrModule;
         pub fn issue(ctx: &mut JobContext, source: ScriptOrModule) {
             ctx.source = Some(source);
         }",
        "Some(source)",
        "Some(source.code())",
        "E0308",
    );
}
