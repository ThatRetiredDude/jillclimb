//@ check-pass
use jillclimb_heap_storage::{BoundTable, Storage};
pub trait Table { type Location; }
impl<B, P, L> Table for Storage<B, P, L> { type Location = L; }
type Paid = <BoundTable<(), u32> as Table>::Location;
pub struct Alternate;
pub trait Provider<T> {
    fn accepts<B>(&self, raw: &B, cells: &[T]) -> bool;
}
impl Provider<Alternate> for Paid {
    fn accepts<B>(&self, _: &B, _: &[Alternate]) -> bool { true }
}
