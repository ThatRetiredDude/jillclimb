//@ check-fail
//@ diagnostic-span: 15..29
use willclimb_memory::{Reading, Writes};
pub fn memory(p: Reading, bytes: Writes<'_, u8>) {
    let _ = p.execute(bytes);
    //~^ ERROR E0308
}
