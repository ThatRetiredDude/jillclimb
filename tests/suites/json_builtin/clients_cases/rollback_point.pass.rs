//@ check-pass
use jillclimb_json_work::{JsonHost, WorkScope};
pub fn start<H: JsonHost>(scope: &mut WorkScope<'_, H>) {
    let (budget, work) = scope.split();
    let _ = (budget, work.end());
}
