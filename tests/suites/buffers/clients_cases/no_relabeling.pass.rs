//@ check-pass
use jillclimb_buffers::{BufferId, BufferSlot};
pub fn relocate<B>(slot: &mut BufferSlot<B>, other: &mut BufferSlot<B>, _id: BufferId) {
    core::mem::swap(slot, other);
}
