//@ check-fail
//@ diagnostic-span: 25..38
use willclimb_snapshot::{Input, MemoryBounds, SnapshotReader, TableBounds};
use willclimb_task::{Host, Task};
pub fn open<H: Host, R: SnapshotReader>(
    input: &mut Input<'_, H, R>, task: &mut Task<'_, H>,
    memory: MemoryBounds, table: TableBounds,
) {
    let _ = input.memory(task, memory);
    let _ = input.table(task, 0_usize);
    //~^ ERROR E0308
}
