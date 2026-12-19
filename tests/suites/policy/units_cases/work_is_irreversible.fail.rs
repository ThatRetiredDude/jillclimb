//@ check-fail
//@ diagnostic-span: 5..73
use jillclimb_policy::{Budget, Cancellation, live};
pub fn refund(host: &impl Cancellation, budget: &mut Budget) {
    drop(budget.reserve_live(host, jillclimb_policy::Resource::Fuel, 1));
    //~^ ERROR E0277
    //~| ERROR E0277
    let _ = budget.release::<core::convert::Infallible>(live::Jobs, 1);
}
