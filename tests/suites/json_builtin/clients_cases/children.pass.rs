//@ check-pass
use jillclimb_json_output::{Children, Source};
pub fn empty() -> Children { Children::Indexed { source: Source::Elements, next: 0, end: 0 } }
