//@ check-fail
//@ diagnostic-span: 32..46
use jillclimb_json_work::{JsonHost, Measured, WorkScope};
pub async fn visit<H: JsonHost>(host: &H, scope: &mut WorkScope<'_, H>, input: Measured<'_>, other: &[u16]) {
    let (budget, work) = scope.split();
    let _ = other;
    let _ = work.prepare(host, budget, other).await;
    //~^ ERROR E0308
}
