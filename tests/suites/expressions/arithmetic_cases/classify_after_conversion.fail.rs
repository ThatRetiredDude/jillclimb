//@ check-fail
//@ diagnostic-span: 5..20
use jillclimb_expressions::{Numeric, NumericPair};
use jillclimb_value::Value;
pub fn classify(left: Numeric, right: Numeric, _raw: Value) -> NumericPair {
    left.pair(_raw)
    //~^ ERROR E0308
}
