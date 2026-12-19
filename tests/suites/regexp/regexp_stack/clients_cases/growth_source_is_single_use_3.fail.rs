//@ check-fail
//@ diagnostic-span: 13..26
use jillclimb_regexp_match::{Expansion, Frame};
pub fn probe(growth: Expansion, frames: &[Frame]) {
    let _ = growth.need();
    //~^ ERROR E0061
    let _ = growth.source(frames);
}
