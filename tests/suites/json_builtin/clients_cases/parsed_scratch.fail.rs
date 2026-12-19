//@ check-fail
//@ diagnostic-span: 5..70
use jillclimb_json_work::{JsonHost, Measured, WorkScope};
pub async fn visit<H: JsonHost>(host: &H, scope: &mut WorkScope<'_, H>, input: Measured<'_>) {
    let (budget, work) = scope.split();
    let Ok(prepared) = work.prepare(host, budget, input).await else { return };
    let doc = prepared.parse(|| Ok::<_, ()>(())).await;
    let _ = work.set(host, budget, 0, Default::default()); drop(doc);
    //~^ ERROR E0499
    let _ = work.set(host, budget, 0, Default::default());
}
