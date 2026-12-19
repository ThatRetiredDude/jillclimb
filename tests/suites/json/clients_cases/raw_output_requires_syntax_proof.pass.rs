//@ check-pass
use jillclimb_heap::RawJsonId;
use jillclimb_json_output::Scalar;
pub fn emit(raw: RawJsonId) -> Scalar { Scalar::Raw(raw) }
