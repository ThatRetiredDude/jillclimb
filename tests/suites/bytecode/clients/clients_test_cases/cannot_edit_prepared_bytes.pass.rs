//@ check-pass
use jillclimb_image_storage::Published;
use jillclimb_policy::{Budget, Cancellation, Fault};
pub async fn publish(host: &impl Cancellation, budget: &mut Budget, bytes: Vec<u8>)
    -> Result<Published<Vec<u8>, usize>, Fault<core::convert::Infallible>>
{
    Published::prepare(host, budget, bytes, async |payload, _| {
        let checked = &*payload;
        let length = payload.len();
        Ok((checked, length))
    }).await
}
