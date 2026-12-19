//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_policy::{Budget, Cancellation, RequestScope, Resource};
pub fn use_meter(host: &impl Cancellation, budget: &mut Budget) {
    let mut guard = RequestScope::new(budget, host);
    let (meter, _) = guard.split();
    let _ = guard.split();
    //~^ ERROR E0499
    let _ = meter.spend(host, Resource::Fuel, 1);
}
