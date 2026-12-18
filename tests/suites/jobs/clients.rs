//! External clients of the internal reaction protocol.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A result ID alone cannot stand in for an attached disposal.
#[test]
fn disposal_reaction_needs_an_owner() {
    check(
        "use jillclimb_jobs::{Disposal, Reactions};
         pub fn reaction(owner: Disposal) -> Reactions { Reactions::Dispose(owner) }",
        "Dispose(owner)",
        "Dispose(owner.output())",
        "E0308",
    );
}

/// An ordinary promise resolver cannot serve as an unpublished disposal result.
#[test]
fn resolver_is_not_disposal_output() {
    check(
        "use jillclimb_jobs::Resolver;
         use jillclimb_promise_objects::DisposalOutput;
         pub fn take(output: DisposalOutput, pair: Resolver) -> DisposalOutput {
             let _ = pair;
             output
         }",
        "    output",
        "    pair",
        "E0308",
    );
}

/// An external client cannot reconstruct a disposal result from a promise ID.
#[test]
fn disposal_output_has_no_public_constructor() {
    check(
        "use jillclimb_promise_objects::DisposalOutput;
         pub fn take(output: DisposalOutput) -> DisposalOutput { output }",
        "{ output }",
        "{ DisposalOutput(output.promise()) }",
        "E0423",
    );
}
