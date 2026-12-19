//@ check-fail
//@ diagnostic-span: 5..25
use jillclimb_buffers::{BufferId, BufferSlot};
pub fn relocate<B>(slot: &mut BufferSlot<B>, other: &mut BufferSlot<B>, _id: BufferId) {
    let _ = &mut slot.0;
    //~^ ERROR E0616
}
