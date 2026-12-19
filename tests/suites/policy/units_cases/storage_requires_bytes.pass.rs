//@ check-pass
use jillclimb_policy::{Reservation, live};
pub fn take(guard: &mut Reservation<'_>, _other: &mut Reservation<'_, live::Frames>) {
    let _ = guard.reclaim_storage::<core::convert::Infallible>(1);
}
