//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb_jobs::JobSlot;
pub fn extract(slot: &mut JobSlot) -> JobSlot {
    slot.clone()
    //~^ ERROR E0599
}
