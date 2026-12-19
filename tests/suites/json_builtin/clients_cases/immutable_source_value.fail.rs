//@ check-fail
//@ diagnostic-span: 34..75
use jillclimb_json_work::Original;
pub fn visit(o: &mut Original) { o.initial = jillclimb_value::Value::Null; }
//~^ ERROR E0616
