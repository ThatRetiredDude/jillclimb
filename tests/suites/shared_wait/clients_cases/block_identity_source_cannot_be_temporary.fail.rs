//@ check-fail
//@ diagnostic-span: 31..42
use jillclimb::{SharedMemory, SharedBlocks};
pub fn grant() {
    static BLOCKS: SharedBlocks = SharedBlocks::new();
    let _temporary = SharedBlocks::new();
    let _ = SharedMemory::new(&_temporary, &mut [], 0, None);
    //~^ ERROR E0597
}
