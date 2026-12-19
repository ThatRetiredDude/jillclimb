//@ check-fail
//@ diagnostic-span: 9..22
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};
pub async fn inspect<H: HeapHost + ProgramHost>(
    programs: &mut Programs<H>, host: &H, budget: &mut Budget,
    heap: &mut Heap<H>, code: CodeId,
) {
    if let Ok(meta) = programs.import_meta(host, budget, heap, code).await {
        *meta = None;
        //~^ ERROR E0614
    }
}
