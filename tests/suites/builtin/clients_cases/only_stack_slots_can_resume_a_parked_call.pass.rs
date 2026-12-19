//@ check-pass
use jillclimb_builtin::{Parked, Resume};
use jillclimb_frames::ArgumentSlots;
pub fn activate(next: Parked, args: ArgumentSlots<'_>) -> Option<Resume<'_>> {
   next.in_frame(args)
}
