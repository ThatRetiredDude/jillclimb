//@ check-fail
//@ diagnostic-span: 5..63
use willclimb_snapshot::{Input, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn restore<H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::TableBounds, input: &mut Input<'_, H, R>, task: &mut Task<'_, H>
) {
    let table = input.table(task, bounds).unwrap();
    let _ = task.end_restore(); let _ = table.restore().await;
    //~^ ERROR E0499
}
