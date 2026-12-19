//@ check-fail
//@ diagnostic-span: 4..32
use jillclimb_builtin::{Parked, Resume};
use jillclimb_frames::ArgumentSlots;
pub fn activate(next: Parked, args: ArgumentSlots<'_>) -> Option<Resume<'_>> {
   next.in_frame(args.values())
   //~^ ERROR E0308
}
