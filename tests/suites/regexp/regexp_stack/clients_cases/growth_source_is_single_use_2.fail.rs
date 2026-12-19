//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_regexp_match::{Expansion, Frame};
pub fn probe(growth: Expansion, frames: &[Frame]) {
    let _ = growth.start;
    //~^ ERROR E0616
    let _ = growth.source(frames);
}
