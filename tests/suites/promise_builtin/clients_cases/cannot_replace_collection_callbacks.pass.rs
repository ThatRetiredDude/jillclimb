//@ check-pass
use jillclimb_promise_aggregate::Collector;
use jillclimb_jobs::Callbacks;
pub fn inspect(group: &mut Collector, pair: Callbacks) {
    let _ = (group.callbacks(), pair);
}
