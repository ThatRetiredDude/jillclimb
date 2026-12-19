//@ check-fail
//@ diagnostic-span: 27..54
use jillclimb::Runtime;
use jillclimb_heap::Heap;
use jillclimb_programs::Programs;
use jillclimb_module_jobs::{Pending, request};
pub fn inspect<H: Runtime>(code: &Programs<H>, heap: &Heap<H>, budget: &jillclimb_policy::Budget, job: &Pending<'_, H>) {
    let _ = request(code, heap, budget, job.import());
    //~^ ERROR E0308
}
