//@ check-fail
//@ diagnostic-span: 13..41
use jillclimb::{ObjectId, Runtime};
use jillclimb_atomics_wait::{Context, Ready};
use jillclimb_realm_lease::Changes;
use jillclimb_shared_wait::Reason;

pub async fn deliver<H: Runtime>(
    cx: &mut Context<'_, H>, id: ObjectId, ready: Ready<'_, H>, changes: &Changes,
) {
    let _ = cx.wake(id, Reason::Timeout).await;
    //~^ ERROR E0624
}
