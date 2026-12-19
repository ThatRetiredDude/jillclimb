//@ check-fail
//@ diagnostic-span: 11..35
use jillclimb_builtin_work::{Parked, Reply, Resume};
use jillclimb_frames::ArgumentSlots;
pub fn rejoin(reply: Reply<Parked>, slots: ArgumentSlots<'_>) -> Option<Reply<Resume<'_>>> {
    reply.in_frame(slots.values())
    //~^ ERROR E0308
}
