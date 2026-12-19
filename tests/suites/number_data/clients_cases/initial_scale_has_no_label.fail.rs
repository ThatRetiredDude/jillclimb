//@ check-fail
//@ diagnostic-span: 42..52
use jillclimb_number_data::CompactScale;
pub fn varies(s: CompactScale) -> bool { s.varies() }
//~^ ERROR E0599
