//@ check-fail
//@ diagnostic-span: 13..58
use willclimb_snapshot::{Input, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn restore<H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::TableBounds, input: &mut Input<'_, H, R>, task: &mut Task<'_, H>
) {
    let table = input.table(task, bounds).unwrap();
    let _ = table.restore().await; let _ = table.count();
    //~^ ERROR E0382
}
