//@ check-pass
use jillclimb_policy::{Cancellation, Reservation, live};
pub async fn extend(host: &impl Cancellation, guard: &mut Reservation<'_>, _other: &mut Reservation<'_, live::Jobs>) {
    let _ = guard.extend_storage(host, 1, || core::future::ready(
        Ok::<_, core::convert::Infallible>([0u8])
    )).await;
}
