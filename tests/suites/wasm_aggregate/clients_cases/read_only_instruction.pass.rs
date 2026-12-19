//@ check-pass
use willclimb_memory::{Reading, Writes};
pub fn memory(p: Reading, bytes: Writes<'_, u8>) {
    let _ = p.execute(bytes.read());
}
