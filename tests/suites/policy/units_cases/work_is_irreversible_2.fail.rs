//@ check-fail
//@ diagnostic-span: 57..89
use jillclimb_policy::{Budget, Cancellation, live};
pub fn refund(host: &impl Cancellation, budget: &mut Budget) {
    drop(budget.reserve_live(host, live::Frames, 1));
    let _ = budget.release::<core::convert::Infallible>(jillclimb_policy::Resource::Fuel, 1);
    //~^ ERROR E0277
}
