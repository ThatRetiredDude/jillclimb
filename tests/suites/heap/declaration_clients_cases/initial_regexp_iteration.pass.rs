//@ check-pass
use jillclimb_heap::{Heap, HeapHost, RegExpIteration};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, StringId};

pub fn install<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, regexp: ObjectId, input: StringId,
) {
    let capture = RegExpIteration { regexp, input, global: true, unicode: false };
    let _ = heap.create_regexp_iterator(host, budget, capture, None);
}
