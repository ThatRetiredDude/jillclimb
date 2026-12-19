//@ check-fail
//@ diagnostic-span: 13..29
use jillclimb::{Budget, Cancellation};
use jillclimb_shared_wait::{Participant, Place};
pub async fn select(
    p: &Participant<'_>, place: Place<'_>, host: &impl Cancellation, budget: &mut Budget,
) {
    let _ = p.agent().notify(host, budget, || Ok(place), 1).await;
    //~^ ERROR E0599
}
