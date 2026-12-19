//@ check-pass
use jillclimb_json_work::{Guard, JsonHost};
use jillclimb_value::Value;
pub fn add<H: JsonHost>(host: &H, guard: &mut Guard<'_, H>, value: Value) {
    drop(guard.list(host, value));
}
