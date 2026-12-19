//@ check-fail
//@ diagnostic-span: 36..63
use willclimb::{Growth, Value};
pub fn failed(g: Growth) -> bool { matches!(g, Value::I32(-1)) }
//~^ ERROR E0308
