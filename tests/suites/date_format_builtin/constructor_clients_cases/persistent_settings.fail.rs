//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_date_locale::{Constructor, Resolved};

pub fn retain(value: Resolved, alternative: Resolved) -> Option<Constructor> {
    let mut admitted = value.constructor()?;
    let _ = alternative.options();
    Some(value)
    //~^ ERROR E0308
}
