//@ check-fail
//@ diagnostic-span: 5..38
use willclimb_snapshot::{Output, Segment, SnapshotError, SnapshotWriter};
use willclimb_task::{Host, Task};
pub fn capture<H: Host, W: SnapshotWriter>(
    task: &Task<'_, H>, writer: &mut W, declaration: Segment<'_>
) -> Result<(), SnapshotError> {
    let mut out = Output::new(task, writer)?;
    out.segment(declaration, 1_usize)
    //~^ ERROR E0308
}
