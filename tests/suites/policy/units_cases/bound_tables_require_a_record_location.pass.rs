//@ check-pass
use jillclimb_heap_storage::{BoundTable, Metered};
pub fn install<B>(slots: BoundTable<B, u32>, paid: Metered<B>) -> BoundTable<B, u32> {
    (slots, paid).0
}
