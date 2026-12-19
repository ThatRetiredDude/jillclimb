//@ check-fail
//@ diagnostic-span: 37..50
use willclimb::{EqRef, I31};
pub fn make() -> EqRef { EqRef::I31(I31(u32::MAX)) }
//~^ ERROR E0423
