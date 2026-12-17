//! Bulk buffer operations keep publication under the control of the meter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A view caller cannot supply a synchronous callback to write shared elements.
#[test]
fn cannot_supply_unrestricted_edit() {
    check(
        "use jillclimb_buffers::{BufferHost, Buffers};
         use jillclimb_buffer_span::{Overlap, Span};
         use jillclimb_policy::{Budget, Fault};
         pub async fn write<H: BufferHost>(span: Span, h: &H, b: &mut Budget, store: &mut Buffers<H>)
             -> Result<(), Fault<H::Error>> {
             span.copy_from(h, b, store, span, Overlap::Within).await
         }",
        "copy_from(h, b, store, span, Overlap::Within)",
        "edit(h, b, store, |writes, budget| writes.reverse(budget))",
        "E0624",
    );
}

/// Only the transfer implementation can create or inspect a paid chunk.
#[test]
fn payment_is_private() {
    check(
        "pub use jillclimb_buffer_span::Span;",
        "::Span",
        "::FundedChunk",
        "E0603",
    );
}
