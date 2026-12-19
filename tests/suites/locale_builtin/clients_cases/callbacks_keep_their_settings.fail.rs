//@ check-fail
//@ diagnostic-span: 7..48
use jillclimb_locale_options::{Pending, Settings};
use jillclimb_value::Value;
pub fn read(pending: &mut Pending, settings: Settings, value: Value)
    { pending.settings = settings; drop(pending.resume(value)); }
    //~^ ERROR E0616
