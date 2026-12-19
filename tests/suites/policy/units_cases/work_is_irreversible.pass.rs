//@ check-pass
use jillclimb_policy::{Budget, Cancellation, live};
pub fn refund(host: &impl Cancellation, budget: &mut Budget) {
    drop(budget.reserve_live(host, live::Frames, 1));
    let _ = budget.release::<core::convert::Infallible>(live::Jobs, 1);
}
