//@ check-fail
//@ diagnostic-span: 10..49
use jillclimb_locale_options::Cursor;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
pub fn read<H: HeapHost>(
    cursor: Cursor, host: &H, budget: &mut Budget, heap: &mut Heap<H>
) { drop(cursor.accept(host, budget, heap, None)); }
//~^ ERROR E0599
