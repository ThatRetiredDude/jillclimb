//@ check-fail
//@ diagnostic-span: 5..46
use jillclimb_date_locale::{Constructor, Resolved};

pub fn retain(value: Resolved, alternative: Resolved) -> Option<Constructor> {
    let mut admitted = value.constructor()?;
    admitted.options = alternative.options();
    //~^ ERROR E0616
    Some(admitted)
}
