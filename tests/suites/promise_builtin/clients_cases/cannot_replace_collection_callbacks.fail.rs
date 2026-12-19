//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_promise_aggregate::Collector;
use jillclimb_jobs::Callbacks;
pub fn inspect(group: &mut Collector, pair: Callbacks) {
    group.callbacks = pair;
    //~^ ERROR E0616
}
