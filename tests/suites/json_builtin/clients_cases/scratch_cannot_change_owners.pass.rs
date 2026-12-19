//@ check-pass
use jillclimb_json_work::{JsonHost, WorkScope};
pub fn swap<H: JsonHost>(a: &mut WorkScope<'_, H>, b: &mut WorkScope<'_, H>) {
    let (_, left) = a.split();
    let (_, right) = b.split();
    let _ = (left.end(), right.end());
}
