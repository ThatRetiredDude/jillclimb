//@ check-pass
use jillclimb::Activation;
use jillclimb_frames::{JobFrame, Stack, StackHost};
pub async fn dispatch<H: StackHost<Activation>>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    job: <Activation as JobFrame>::JobContext,
    _guest: Activation,
) {
    let _ = stack.push_job(host, job).await;
}
