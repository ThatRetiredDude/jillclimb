//@ check-pass
use jillclimb_regexp::{Pattern, RepeatId};
pub fn request(p: Pattern<'_>, repeat: RepeatId) {
    let _ = p.repeat(repeat);
}
