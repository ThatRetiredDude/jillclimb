//@ check-pass
use jillclimb_json_output::Scalar;
pub fn emit(n: f64) -> Scalar { Scalar::number(n) }
