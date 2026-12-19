//@ check-pass
use jillclimb::{Budget, Cancellation};
use jillclimb_shared_wait::{Participant, Place};
pub async fn select(
    p: &Participant<'_>, place: Place<'_>, host: &impl Cancellation, budget: &mut Budget,
) {
    let _ = p.notify(host, budget, || Ok(place), 1).await;
}
