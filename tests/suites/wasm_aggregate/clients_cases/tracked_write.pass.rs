//@ check-pass
use willclimb_memory::Writes;

pub fn store(mut memory: Writes<'_, u8>) {
    if let Some(dst) = memory.get_mut(0..1) {
        dst.fill(1);
    }
}
