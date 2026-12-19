//@ check-fail
//@ diagnostic-span: 40..48
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_list::Elements;
use jillclimb_iterator_record::Acquisition;
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn begin<H: HeapHost>(h: &H, b: &mut Budget, a: &mut Heap<H>, id: ObjectId, _old: Acquisition) {
    let _ = Elements::All.direct(h, b, a, _old);
    //~^ ERROR E0308
}
