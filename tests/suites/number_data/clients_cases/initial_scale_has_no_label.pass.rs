//@ check-pass
use jillclimb_number_data::CompactScale;
pub fn varies(s: CompactScale) -> bool { s.rounded(1).varies() }
