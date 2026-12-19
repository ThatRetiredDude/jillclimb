//@ check-pass
use jillclimb_heap::ActiveIterator;
use jillclimb_value::ObjectId;
pub fn capture(iterator: ObjectId, method: ObjectId) -> ActiveIterator {
    ActiveIterator { index: 0, iterator, next: method }
}
