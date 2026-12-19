//@ check-pass
use jillclimb_expressions::{Numeric, NumericPair};
use jillclimb_value::Value;
pub fn classify(left: Numeric, right: Numeric, _raw: Value) -> NumericPair {
    left.pair(right)
}
