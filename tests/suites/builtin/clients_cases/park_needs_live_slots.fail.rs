//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_builtin::{Parked, Resume};
use jillclimb_frames::ArgumentSlots;
pub fn save(next: Resume<'_>, args: ArgumentSlots<'_>) -> Option<Parked> {
    next.park()
    //~^ ERROR E0061
}
