//@ check-fail
//@ diagnostic-span: 6..17
use jillclimb_time_zone::{Primary, Zone};
pub fn period(zone: Zone, periods: &[u32; Primary::COUNT]) -> u32 {
    *zone.select(periods)
    //~^ ERROR E0624
}
