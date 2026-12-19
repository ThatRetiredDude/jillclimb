//@ check-fail
//@ diagnostic-span: 47..69
use jillclimb_math_builtin::{Fixed, Reply};
pub fn reply(next: Fixed) -> Reply<'static> { Reply::Many(next, &[]) }
//~^ ERROR E0308
