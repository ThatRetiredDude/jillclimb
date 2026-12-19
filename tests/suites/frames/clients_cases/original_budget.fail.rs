//@ check-fail
//@ diagnostic-span: 13..45
use jillclimb_frames::Resuming;
pub fn inspect(target: Resuming<'_>) {
    let _ = target.budget().memory_refund(1);
    //~^ ERROR E0596
}
