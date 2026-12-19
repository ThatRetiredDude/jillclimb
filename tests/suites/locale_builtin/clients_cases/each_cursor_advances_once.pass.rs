//@ check-pass
use jillclimb_locale_options::Cursor;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn read<H: HeapHost>(
    cursor: Cursor, host: &H, budget: &mut Budget, heap: &mut Heap<H>
) { drop(cursor.advance(host, budget, heap)); }
