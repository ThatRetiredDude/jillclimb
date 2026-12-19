//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_builtin_work::{Parked, Preparation, Resume};
use jillclimb_frames::ArgumentSlots;
pub fn save(next: Preparation<Resume<'_>>, slots: ArgumentSlots<'_>) -> Option<Preparation<Parked>> {
    next.park()
    //~^ ERROR E0061
}
