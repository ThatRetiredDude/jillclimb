//@ check-pass
use willclimb::{Host, Reply};
pub async fn fail<H: Host>(reply: Reply<'_, '_, H>) {
    let _ = reply.resume(Err(willclimb::CallbackError::Trap(willclimb::Trap::Unreachable))).await;
}
