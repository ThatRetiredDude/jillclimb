//@ check-fail
//@ diagnostic-span: 5..71
use jillclimb_call::Request;
use jillclimb_json_stringify::{Resume, stringify};
use jillclimb_json_work::{Context, Guard, JsonHost};
use jillclimb_value::Value;
pub fn reply<H: JsonHost>(context: &Context<'_, H>, guard: &mut Guard<'_, H>,
                          _peer: &mut Guard<'_, H>, next: Resume) {
    let (_budget, _heap, _) = _peer.split();
    drop(stringify(context, _budget, _heap, guard.split().2, Request::Resume(next, Ok(Value::Null))));
    //~^ ERROR E0061
}
