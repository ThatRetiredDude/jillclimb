//@ check-fail
//@ diagnostic-span: 5..77
use jillclimb_json_work::{Guard, JsonHost};
use jillclimb_value::Value;
pub fn add<H: JsonHost>(host: &H, guard: &mut Guard<'_, H>, value: Value) {
    let (b, h, w) = guard.split(); drop(w.list(host, b, h, w.end(), value));
    //~^ ERROR E0624
}
