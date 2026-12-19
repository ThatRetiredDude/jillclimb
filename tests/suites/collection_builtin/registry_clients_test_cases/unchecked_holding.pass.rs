//@ check-pass
use jillclimb_weak_cell::{Holding, Target};
pub fn capture(target: Target) -> Option<Holding> {
    let held = target.value();
    Holding::new(target, held)
}
