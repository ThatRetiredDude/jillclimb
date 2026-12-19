//@ check-pass
use jillclimb_time_zone::{Primary, Zone};
pub fn period(zone: Zone, periods: &[u32; Primary::COUNT]) -> u32 {
    *zone.primary().select(periods)
}
