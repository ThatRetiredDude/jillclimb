//@ check-pass
use jillclimb_math_builtin::{Fixed, Reply};
pub fn reply(next: Fixed) -> Reply<'static> { Reply::Fixed(next) }
