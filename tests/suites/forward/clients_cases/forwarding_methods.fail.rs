//@ check-fail
//@ diagnostic-span: 29..70
use jillclimb_forward::Method;
pub fn select() -> Method { jillclimb_intrinsic::FunctionMethod::Bind }
//~^ ERROR E0308
