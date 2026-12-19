//@ check-pass
use jillclimb_builtin_work::{Method, RegExp};
pub fn select() -> Method {
    Method::RegExp(RegExp::Match)
}
