//@ check-pass
use jillclimb_date_locale::{Constructor, Resolved};

pub fn retain(value: Resolved, alternative: Resolved) -> Option<Constructor> {
    let mut admitted = value.constructor()?;
    let _ = alternative.options();
    Some(admitted)
}
