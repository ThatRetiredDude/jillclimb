//@ check-pass
use willclimb::module::{Global, ValType};
pub fn declare() { let _ = Global::imported(0, ValType::I32, true); }
