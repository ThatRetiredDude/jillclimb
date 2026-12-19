//@ check-pass
use jillclimb::{Budget, Cancellation};
use jillclimb_shared_wait::{Agent, Place};

pub async fn wait(owner: Agent<'_>, place: Place<'_>, host: &impl Cancellation, budget: &mut Budget) {
    let sleep = owner.sleep(host, budget, || Ok(place), 0).await.unwrap();
    owner.retire();
    drop(sleep); drop(owner);
}
