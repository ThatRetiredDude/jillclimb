//@ check-fail
//@ diagnostic-span: 9..70
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};

fn install<H: ProgramHost + HeapHost>(
    programs: &mut Programs<H>, peer: &mut Programs<H>,
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, code: CodeId,
) {
    if let Ok(installed) = programs.install_module(host, budget, heap, code) {
        core::mem::swap(programs, peer); let _ = installed.program();
        //~^ ERROR E0499
        core::mem::swap(programs, peer);
    }
}
