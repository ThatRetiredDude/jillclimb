//@ check-fail
//@ diagnostic-span: 19..34
use jillclimb_heap_storage::BoundTable;
pub fn read<B: AsRef<[u32]> + AsRef<[u64]>>(slots: &BoundTable<B, u32>) {
    let _ = slots.read::<u64, ()>();
    //~^ ERROR E0277
}
