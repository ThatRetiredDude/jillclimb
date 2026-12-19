//@ check-fail
//@ diagnostic-span: 13..34
use willclimb_snapshot::{Input, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn restore<H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::TableBounds, input: &mut Input<'_, H, R>, task: &mut Task<'_, H>
) {
    let table = input.table(task, bounds).unwrap();
    let _ = table.values.finish();
    //~^ ERROR E0616
}
