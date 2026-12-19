//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_weak_cell::{Holding, Target};
pub fn capture(target: Target) -> Option<Holding> {
    let held = target.value();
    Some(Holding { target, held })
    //~^ ERROR E0451
}
