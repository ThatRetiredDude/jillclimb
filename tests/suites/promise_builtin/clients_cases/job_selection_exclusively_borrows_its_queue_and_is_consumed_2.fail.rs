//@ check-fail
//@ diagnostic-span: 17..76
use jillclimb_heap::{Heap, HeapHost, RequestOwner};
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_policy::Budget;
use jillclimb_promise_builtin::NextJob;

pub async fn run<H: HeapHost + JobHost<RequestOwner = RequestOwner>>(
    host: &H, heap: &mut Heap<H>, budget: &mut Budget, queue: &mut Jobs<H>,
) {
    if let Ok(Some(job)) = NextJob::select(queue) {
        let _context = job.context();
        let _ = job.start(host, budget, heap).await; let _ = job.context();
        //~^ ERROR E0382
    }
}
