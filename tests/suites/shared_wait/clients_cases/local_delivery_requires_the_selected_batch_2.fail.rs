//@ check-fail
//@ diagnostic-span: 29..100
use jillclimb_shared_wait::{Batch, Delivery};
pub fn select(batch: Batch, _owner: jillclimb_shared_wait::Enrollment) -> Option<Delivery> {
    Some(Delivery::Selected({ let mut issued = batch.deliveries()?; issued.owner = _owner; issued }))
    //~^ ERROR E0616
}
