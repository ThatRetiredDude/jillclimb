//@ check-fail
//@ diagnostic-span: 28..52
use jillclimb_time_zone::{Primary, Zone};
pub fn offset(zone: Zone) -> i32 {
    *zone.primary().select(&[0; Primary::COUNT - 1])
    //~^ ERROR E0308
}
