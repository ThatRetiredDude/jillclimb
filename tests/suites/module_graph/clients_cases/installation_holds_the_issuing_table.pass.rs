//@ check-pass
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};

fn install<H: ProgramHost + HeapHost>(
    programs: &mut Programs<H>, peer: &mut Programs<H>,
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, code: CodeId,
) {
    if let Ok(installed) = programs.install_module(host, budget, heap, code) {
        let _ = installed.program();
        core::mem::swap(programs, peer);
    }
}
