//@ check-fail
//@ diagnostic-span: 19..41
use jillclimb::Activation;
use jillclimb_frames::{JobFrame, Stack, StackHost};
pub async fn dispatch<H: StackHost<Activation>>(
    host: &H,
    stack: &mut Stack<'_, H, Activation>,
    job: <Activation as JobFrame>::JobContext,
    _guest: Activation,
) {
    let _ = stack.push_job(host, _guest).await;
    //~^ ERROR E0308
}
