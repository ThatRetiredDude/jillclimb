//@ check-fail
//@ diagnostic-span: 37..45
use willclimb::{EqRef, I31};
pub fn make() -> EqRef { EqRef::I31(u32::MAX) }
//~^ ERROR E0308
