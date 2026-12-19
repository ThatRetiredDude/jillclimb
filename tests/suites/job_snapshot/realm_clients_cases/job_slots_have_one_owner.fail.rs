//@ check-fail
//@ diagnostic-span: 5..10
use jillclimb_jobs::JobSlot;
pub fn extract(slot: &mut JobSlot) -> JobSlot {
    *slot
    //~^ ERROR E0507
}
