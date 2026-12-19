//@ check-fail
//@ diagnostic-span: 13..34
use jillclimb_policy::{Cancellation, Reservation, live};
pub async fn extend(host: &impl Cancellation, guard: &mut Reservation<'_>, _other: &mut Reservation<'_, live::Jobs>) {
    let _ = _other.extend_storage(host, 1, || core::future::ready(
    //~^ ERROR E0599
        Ok::<_, core::convert::Infallible>([0u8])
    )).await;
}
