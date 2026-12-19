//@ check-pass
use jillclimb_array_from::{AsyncResume, Resume};
pub fn select(sync: Resume, _parked: AsyncResume) -> Resume { sync }
