//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_json_work::{Edit, JsonHost, JsonRecord, WorkScope};
pub async fn replay<H: JsonHost>(
    host: &H, scope: &mut WorkScope<'_, H>, row: JsonRecord
) {
    let (budget, work) = scope.split();
    let _ = row.original();
    let Some(entry) = work.read(0).ok() else { return };
    let _ = entry;
    let _ = work.push(host, budget, Edit::Empty).await;
    let _ = work.set(host, budget, 0, Edit::Empty);
    let _ = work.records_mut(host, budget, 0..1);
    //~^ ERROR E0599
}
