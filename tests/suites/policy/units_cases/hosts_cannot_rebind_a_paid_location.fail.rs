//@ check-fail
//@ diagnostic-span: 1..57
use jillclimb_heap_storage::{BoundTable, Storage};
pub trait Table { type Location; }
impl<B, P, L> Table for Storage<B, P, L> { type Location = L; }
type Paid = <BoundTable<(), u32> as Table>::Location;
pub struct Alternate;
pub trait Provider<T> {
    fn accepts<B>(&self, raw: &B, cells: &[T]) -> bool;
}
impl jillclimb_heap_storage::Binding<Alternate> for Paid {
//~^ ERROR E0277
    fn accepts<B>(&self, _: &B, _: &[Alternate]) -> bool { true }
}
