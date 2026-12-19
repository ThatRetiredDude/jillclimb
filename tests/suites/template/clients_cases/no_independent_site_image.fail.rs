//@ check-fail
//@ diagnostic-span: 51..67
use jillclimb_bytecode::{Program, Target};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};
async fn lookup<H: HeapHost + ProgramHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, table: &Programs<H>,
    _other: &Program<&[u8]>, id: CodeId, pc: Target,
) {
    let _ = jillclimb_template::get(host, budget, heap, _other, id, pc).await;
    //~^ ERROR E0308
}
