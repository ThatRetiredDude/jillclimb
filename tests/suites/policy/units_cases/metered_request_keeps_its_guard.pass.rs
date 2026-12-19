//@ check-pass
use jillclimb_policy::{Budget, Cancellation, RequestScope, Resource};
pub fn use_meter(host: &impl Cancellation, budget: &mut Budget) {
    let mut guard = RequestScope::new(budget, host);
    let (meter, _) = guard.split();
    // spend
    let _ = meter.spend(host, Resource::Fuel, 1);
}
