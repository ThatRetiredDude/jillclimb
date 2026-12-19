//@ check-fail
//@ diagnostic-span: 41..66
use jillclimb_heap::RawJsonId;
use jillclimb_json_output::Scalar;
pub fn emit(raw: RawJsonId) -> Scalar { Scalar::Raw(raw.string()) }
//~^ ERROR E0308
