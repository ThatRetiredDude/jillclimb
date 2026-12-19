//@ check-fail
//@ diagnostic-span: 15..23
use jillclimb_temporal_math::{Step, RoundingMode, round};
pub fn calculate(ns: i128, interval: i128) -> Option<i128> {
    round(ns, interval, RoundingMode::Floor)
    //~^ ERROR E0308
}
