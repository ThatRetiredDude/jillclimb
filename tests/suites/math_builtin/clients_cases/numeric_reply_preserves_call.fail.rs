//@ check-fail
//@ diagnostic-span: 57..80
use jillclimb_call::Call;
use jillclimb_math_builtin::{Many, Reply};
pub fn reply(next: Many, call: Call<'_>) -> Reply<'_> { Reply::Many(next, call) }
//~^ ERROR E0308
