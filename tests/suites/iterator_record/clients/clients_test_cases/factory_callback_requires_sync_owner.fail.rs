//@ check-fail
//@ diagnostic-span: 61..72
use jillclimb_array_from::{AsyncResume, Resume};
pub fn select(sync: Resume, _parked: AsyncResume) -> Resume { _parked }
//~^ ERROR E0308
