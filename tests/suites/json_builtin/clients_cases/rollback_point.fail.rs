//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_json_work::{JsonHost, WorkScope};
pub fn start<H: JsonHost>(scope: &mut WorkScope<'_, H>) {
    let (budget, work) = scope.split();
    let _ = work.guard(budget, 0);
    //~^ ERROR E0599
}
