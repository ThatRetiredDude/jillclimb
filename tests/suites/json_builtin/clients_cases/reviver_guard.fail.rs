//@ check-fail
//@ diagnostic-span: 5..60
use jillclimb_json_revive::{Resume, resume};
use jillclimb_json_work::{Guard, JsonHost};
use jillclimb_value::Value;
pub fn reply<H: JsonHost>(host: &H, call: &mut Guard<'_, H>,
                          _peer: &mut Guard<'_, H>, next: Resume) {
    let (_budget, _heap, _) = _peer.split();
    drop(resume(host, _budget, _heap, call.split().2, next, Ok(Value::Undefined)));
    //~^ ERROR E0061
}
