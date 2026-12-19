//@ check-pass
use jillclimb_time_zone::{Primary, Zone};
pub fn offset(zone: Zone) -> i32 {
    let key: Primary = zone.primary();
    *key.select(&[0; Primary::COUNT])
}
