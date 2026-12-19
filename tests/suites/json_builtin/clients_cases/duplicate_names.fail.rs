//@ check-fail
//@ diagnostic-span: 60..86
use jillclimb_json_work::Original;
pub fn visit(o: &mut Original) -> jillclimb_value::Value { o.last = None; o.initial() }
//~^ ERROR E0616
