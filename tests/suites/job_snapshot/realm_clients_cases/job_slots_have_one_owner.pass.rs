//@ check-pass
use jillclimb_jobs::JobSlot;
pub fn extract(slot: &mut JobSlot) -> JobSlot {
    core::mem::take(slot)
}
