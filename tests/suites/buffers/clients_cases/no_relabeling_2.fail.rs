//@ check-fail
//@ diagnostic-span: 5..34
use jillclimb_buffers::{BufferId, BufferSlot};
pub fn relocate<B>(slot: &mut BufferSlot<B>, other: &mut BufferSlot<B>, _id: BufferId) {
    let _ = slot.edit::<()>(_id);
    //~^ ERROR E0624
}
