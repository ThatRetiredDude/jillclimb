//@ check-fail
//@ diagnostic-span: 13..39
use jillclimb::{ObjectId, Runtime};
use jillclimb_atomics_wait::{Context, Ready};
use jillclimb_realm_lease::Changes;
use jillclimb_shared_wait::Reason;

pub async fn deliver<H: Runtime>(
    cx: &mut Context<'_, H>, id: ObjectId, ready: Ready<'_, H>, changes: &Changes,
) {
    let _ = ready.consume(changes, cx).await;
    //~^ ERROR E0061
}
