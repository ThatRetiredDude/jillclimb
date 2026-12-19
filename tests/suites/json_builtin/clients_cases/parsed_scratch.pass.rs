//@ check-pass
use jillclimb_json_work::{JsonHost, Measured, WorkScope};
pub async fn visit<H: JsonHost>(host: &H, scope: &mut WorkScope<'_, H>, input: Measured<'_>) {
    let (budget, work) = scope.split();
    let Ok(prepared) = work.prepare(host, budget, input).await else { return };
    let doc = prepared.parse(|| Ok::<_, ()>(())).await;
    drop(doc);
    let _ = work.set(host, budget, 0, Default::default());
}
