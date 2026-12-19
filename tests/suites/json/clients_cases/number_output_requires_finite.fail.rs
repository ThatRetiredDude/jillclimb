//@ check-fail
//@ diagnostic-span: 33..50
use jillclimb_json_output::Scalar;
pub fn emit(n: f64) -> Scalar { Scalar::Number(n) }
//~^ ERROR E0308
