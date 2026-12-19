//@ check-fail
//@ diagnostic-span: 13..59
use jillclimb_regexp_match::{Expansion, Frame};
pub fn probe(growth: Expansion, frames: &[Frame]) {
    let _ = growth.need(frames.len());
    let _ = (growth.source(frames), growth.source(frames));
    //~^ ERROR E0382
}
