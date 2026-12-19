//@ check-fail
//@ diagnostic-span: 43..63
use willclimb_sections::Binary;
pub fn edit(code: &mut Binary<Vec<u8>>) { code.buffer.clear(); }
//~^ ERROR E0616
