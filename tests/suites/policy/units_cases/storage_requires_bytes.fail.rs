//@ check-fail
//@ diagnostic-span: 13..35
use jillclimb_policy::{Reservation, live};
pub fn take(guard: &mut Reservation<'_>, _other: &mut Reservation<'_, live::Frames>) {
    let _ = _other.reclaim_storage::<core::convert::Infallible>(1);
    //~^ ERROR E0599
}
