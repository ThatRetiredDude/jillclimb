//@ check-pass
use jillclimb_array_like::create_index;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};
pub fn append<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, list: ObjectId, length: u32
) -> Result<(), Fault<H::Error>> {
    create_index(host, budget, heap, list,
        jillclimb_array_like::ArrayIndex::new(length).ok_or(Fault::Overflow)?,
        Value::Null)
}
