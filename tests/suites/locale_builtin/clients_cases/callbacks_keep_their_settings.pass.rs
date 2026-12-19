//@ check-pass
use jillclimb_locale_options::{Pending, Settings};
use jillclimb_value::Value;
pub fn read(pending: &mut Pending, settings: Settings, value: Value)
    { drop(pending.resume(value)); }
