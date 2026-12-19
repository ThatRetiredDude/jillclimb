//@ check-fail
//@ diagnostic-span: 30..58
use willclimb::{Host, Reply};
pub async fn fail<H: Host>(reply: Reply<'_, '_, H>) {
    let _ = reply.resume(Err(willclimb::Error::Unlinkable)).await;
    //~^ ERROR E0308
}
