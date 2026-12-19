//@ check-fail
//@ diagnostic-span: 13..34
use jillclimb_policy::Cancellation;
use jillclimb_sort_window::Advance;
use jillclimb_value::Value;
pub fn copy(step: Advance<'_, impl Cancellation>, foreign: Value) {
    let _ = step.copy(0, foreign);
    //~^ ERROR E0308
}
