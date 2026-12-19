//@ check-fail
//@ diagnostic-span: 17..60
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{ProgramHost, Programs};

fn link<H: ProgramHost + HeapHost>(
    host: &H, programs: &Programs<H>, budget: &mut Budget, heap: &mut Heap<H>,
) {
    if let Ok(key) = programs.registry(budget) {
        let _ = heap.create_import_meta(host, budget, &key);
        //~^ ERROR E0308
    }
}
