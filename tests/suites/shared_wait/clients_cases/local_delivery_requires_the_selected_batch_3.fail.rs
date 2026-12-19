//@ check-fail
//@ diagnostic-span: 29..86
use jillclimb_shared_wait::{Batch, Delivery};
pub fn select(batch: Batch, _owner: jillclimb_shared_wait::Enrollment) -> Option<Delivery> {
    Some(Delivery::Selected({ let mut copy = batch; copy.id = 1; copy.deliveries()? }))
    //~^ ERROR E0616
}
