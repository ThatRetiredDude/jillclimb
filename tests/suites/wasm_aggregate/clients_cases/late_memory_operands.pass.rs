//@ check-pass
use willclimb_memory::{Writing, Writes};
pub fn memory(p: Writing, bytes: Writes<'_, u8>) {
    let _ = p.execute(bytes);
}
