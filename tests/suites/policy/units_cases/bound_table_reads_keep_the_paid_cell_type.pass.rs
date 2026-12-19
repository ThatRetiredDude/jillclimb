//@ check-pass
use jillclimb_heap_storage::BoundTable;
pub fn read<B: AsRef<[u32]> + AsRef<[u64]>>(slots: &BoundTable<B, u32>) {
    let _ = slots.read::<u32, ()>();
}
