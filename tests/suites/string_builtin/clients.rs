//! Numeric operand identity belongs to one immutable view of the heap.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A call that can replace the heap must retire the conversion cache first.
#[test]
fn conversion_borrows_one_heap() {
    check(
        "use jillclimb_heap::{Heap, HeapHost};
         use jillclimb_string_builtin::CodeNumbers;
         pub fn replace<H: HeapHost>(heap: &mut Heap<H>, next: Heap<H>) {
             let Ok(strings) = heap.strings() else { return };
             let cache = CodeNumbers::new(strings);
             drop(cache); *heap = next;
         }",
        "drop(cache); *heap = next;",
        "*heap = next; drop(cache);",
        "E0506",
    );
}
