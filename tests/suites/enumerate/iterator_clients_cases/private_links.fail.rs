//@ check-fail
//@ diagnostic-span: 5..65
use jillclimb_heap::{ForInId, ForInScan, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};

pub fn step<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, a: ForInId, b: ForInId,
    peer: &mut Budget,
) -> Result<(), Fault<H::Error>> {
    let first = ForInScan::open(heap, a)?.ok_or(Fault::InvalidState)?;
    let mut second = ForInScan::open(heap, b)?.ok_or(Fault::InvalidState)?;
    heap.batch().commit_for_in(host, budget, b, first.saved())?;
    //~^ ERROR E0599
    let mut batch = second.stage(host, budget, heap)?;
    let (meter, arena) = batch.read();
    arena.check_payer(meter)?;
    batch.commit(None)?;
    Ok(())
}
