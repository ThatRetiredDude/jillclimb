//@ check-pass
use jillclimb::{SharedMemory, SharedBlocks};
pub fn grant() {
    static BLOCKS: SharedBlocks = SharedBlocks::new();
    let _temporary = SharedBlocks::new();
    let _ = SharedMemory::new(&BLOCKS, &mut [], 0, None);
}
