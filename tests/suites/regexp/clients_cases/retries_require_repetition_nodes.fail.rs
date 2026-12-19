//@ check-fail
//@ diagnostic-span: 13..31
use jillclimb_regexp::{Pattern, RepeatId};
pub fn request(p: Pattern<'_>, repeat: RepeatId) {
    let _ = p.repeat(p.root());
    //~^ ERROR E0308
}
