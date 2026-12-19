//@ check-fail
//@ diagnostic-span: 15..58
use willclimb_memory::{Writing, Writes};
pub fn memory(p: Writing, bytes: Writes<'_, u8>) {
    let _ = p.execute(bytes, || willclimb::Value::I32(0));
    //~^ ERROR E0061
}
