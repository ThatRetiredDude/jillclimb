//@ check-pass
use jillclimb_heap::{HeapHost, GeneratorEdit, AsyncGenerator};
pub fn replace<H:HeapHost>(edit:GeneratorEdit<'_,H>,other:AsyncGenerator) {
    let _ = other;
    let _ = edit.rest();
}
