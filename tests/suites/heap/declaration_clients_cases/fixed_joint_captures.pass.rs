//@ check-pass
use jillclimb_heap::{Heap, HeapHost, JointIterator, JointStep};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn advance<H: HeapHost>(heap: &mut Heap<H>, host: &H, budget: &mut Budget, id: ObjectId, _joint: JointIterator) {
    let _ = heap.batch().commit_joint(host, budget, id, JointStep::Enter);
}
