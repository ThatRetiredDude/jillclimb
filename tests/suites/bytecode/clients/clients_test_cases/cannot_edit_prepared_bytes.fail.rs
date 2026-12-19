//@ check-fail
//@ diagnostic-span: 9..53
use jillclimb_image_storage::Published;
use jillclimb_policy::{Budget, Cancellation, Fault};
pub async fn publish(host: &impl Cancellation, budget: &mut Budget, bytes: Vec<u8>)
    -> Result<Published<Vec<u8>, usize>, Fault<core::convert::Infallible>>
{
    Published::prepare(host, budget, bytes, async |payload, _| {
        let checked = &*payload;
        payload.fill(0); let length = payload.len();
        //~^ ERROR E0502
        Ok((checked, length))
    }).await
}
