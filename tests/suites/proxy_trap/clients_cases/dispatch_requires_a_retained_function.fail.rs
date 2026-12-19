//@ check-fail
//@ diagnostic-span: 38..64
use jillclimb_intrinsic::RetainedReflect;
pub fn select() -> RetainedReflect { RetainedReflect::Construct }
//~^ ERROR E0599
