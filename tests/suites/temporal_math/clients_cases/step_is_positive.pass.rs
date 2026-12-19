//@ check-pass
use jillclimb_temporal_math::{Step, RoundingMode, round};
pub fn calculate(ns: i128, interval: i128) -> Option<i128> {
    round(ns, Step::new(interval)?, RoundingMode::Floor)
}
