//@ check-fail
//@ diagnostic-span: 5..86
use jillclimb_json_work::Pending;
use jillclimb_value::{StringId, Value};
pub fn visit(token: Pending<'_>, name: StringId, value: Value) {
    let _ = token.attach::<()>(name, value); let _ = token.attach::<()>(name, value);
    //~^ ERROR E0382
}
