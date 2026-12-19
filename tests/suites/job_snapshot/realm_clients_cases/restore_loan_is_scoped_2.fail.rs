//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_heap::{Heap, HeapHost, JobLinks};
use jillclimb_jobs::{JobHost, Restore};
use jillclimb_policy::Fault;

pub fn bind<'heap, H: HeapHost + JobHost>(
    heap: &'heap mut Heap<H>, jobs: &mut Restore<'heap, H>, other: &mut Restore<'_, H>
) -> Result<JobLinks<'heap, H>, Fault<H::Error>> {
    Ok(JobLinks(heap, None))
    //~^ ERROR E0423
}
