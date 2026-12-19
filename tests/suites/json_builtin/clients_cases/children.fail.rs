//@ check-fail
//@ diagnostic-span: 30..44
use jillclimb_json_output::{Children, Source};
pub fn empty() -> Children { Children::None }
//~^ ERROR E0599
