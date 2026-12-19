//@ check-fail
//@ diagnostic-span: 13..25
use willclimb_memory::{Writing, Writes};
pub fn memory(p: Writing, q: Writing, a: Writes<'_, u8>, b: Writes<'_, u8>) {
    let _ = p.execute(a);
    let _ = p.execute(b);
    //~^ ERROR E0382
}
