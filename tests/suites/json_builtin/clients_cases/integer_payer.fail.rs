//@ check-fail
//@ diagnostic-span: 56..77
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_json_work::{Context, JsonHost};
use jillclimb_policy::Budget;
pub fn prepare<H: JsonHost + BigIntHost>(h: &H, b: &mut Budget, t: &mut BigInts<H>) {
    if let Ok(mut _view) = t.view() { let _ = Context::new(h, b, &mut _view); }
    //~^ ERROR E0308
}
