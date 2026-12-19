//@ check-fail
//@ diagnostic-span: 5..34
use jillclimb_json_work::{JsonHost, WorkScope};
pub fn swap<H: JsonHost>(a: &mut WorkScope<'_, H>, b: &mut WorkScope<'_, H>) {
    let (_, left) = a.split();
    let (_, right) = b.split();
    core::mem::swap(left, right);
    //~^ ERROR E0277
}
