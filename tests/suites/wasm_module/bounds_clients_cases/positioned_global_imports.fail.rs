//@ check-fail
//@ diagnostic-span: 28..64
use willclimb::module::{Global, ValType};
pub fn declare() { let _ = Global::imported(ValType::I32, true); }
//~^ ERROR E0061
