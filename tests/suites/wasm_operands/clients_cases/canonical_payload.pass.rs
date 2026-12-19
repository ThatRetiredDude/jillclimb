//@ check-pass
use willclimb::{EqRef, I31};
pub fn make() -> EqRef { EqRef::I31(I31::from_i32(-1)) }
