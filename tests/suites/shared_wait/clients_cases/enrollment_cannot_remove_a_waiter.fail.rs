//@ check-fail
//@ diagnostic-span: 19..76
use core::num::NonZeroU32;
use jillclimb::{Budget, Cancellation};
use jillclimb_shared_wait::{Agent, Place, Reason, RegistrationOwner};

pub async fn remove(
    agent: &Agent<'_>, place: Place<'_>, host: &impl Cancellation,
    budget: &mut Budget, token: NonZeroU32, owner: RegistrationOwner,
) {
    let _ = agent.remove(host, budget, || Ok(place), token, Reason::Notify).await;
    //~^ ERROR E0061
}
