//@ check-fail
//@ diagnostic-span: 20..62
use jillclimb_builtin_work::{Method, RegExp};
pub fn select() -> Method {
    Method::RegExp(jillclimb_intrinsic::RegExpMethod::Compile)
    //~^ ERROR E0308
}
