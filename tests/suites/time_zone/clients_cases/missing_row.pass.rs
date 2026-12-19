//@ check-pass
use jillclimb_time_zone::{Primary, Zone};
pub fn offset(zone: Zone) -> i32 {
    *zone.primary().select(&[0; Primary::COUNT])
}
