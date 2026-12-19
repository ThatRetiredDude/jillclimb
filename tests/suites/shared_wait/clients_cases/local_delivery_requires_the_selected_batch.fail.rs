//@ check-fail
//@ diagnostic-span: 29..42
use jillclimb_shared_wait::{Batch, Delivery};
pub fn select(batch: Batch, _owner: jillclimb_shared_wait::Enrollment) -> Option<Delivery> {
    Some(Delivery::Selected(batch.local()))
    //~^ ERROR E0308
}
