//@ check-fail
//@ diagnostic-span: 5..44
use jillclimb_constructor_prototype::Lookup;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, Value};
pub fn reply<H: HeapHost>(
    lookup: Lookup, host: &H, budget: &mut Budget, heap: &Heap<H>,
    other: ObjectId, default: Intrinsic, value: Value,
) {
    let _ = lookup.0; let _ = lookup.finish(host, budget, heap, value);
    //~^ ERROR E0616
}
