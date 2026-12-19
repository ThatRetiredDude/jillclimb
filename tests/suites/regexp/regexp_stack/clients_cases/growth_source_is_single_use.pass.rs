//@ check-pass
use jillclimb_regexp_match::{Expansion, Frame};
pub fn probe(growth: Expansion, frames: &[Frame]) {
    let _ = growth.need(frames.len());
    let _ = growth.source(frames);
}
