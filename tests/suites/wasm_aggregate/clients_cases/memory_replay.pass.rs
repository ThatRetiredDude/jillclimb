//@ check-pass
use willclimb_memory::{Writing, Writes};
pub fn memory(p: Writing, q: Writing, a: Writes<'_, u8>, b: Writes<'_, u8>) {
    let _ = p.execute(a);
    let _ = q.execute(b);
}
