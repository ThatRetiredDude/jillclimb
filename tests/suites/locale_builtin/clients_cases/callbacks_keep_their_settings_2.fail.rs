//@ check-fail
//@ diagnostic-span: 12..27
use jillclimb_locale_options::{Pending, Settings};
use jillclimb_value::Value;
pub fn read(pending: &mut Pending, settings: Settings, value: Value)
    { drop(pending.start()); }
    //~^ ERROR E0599
