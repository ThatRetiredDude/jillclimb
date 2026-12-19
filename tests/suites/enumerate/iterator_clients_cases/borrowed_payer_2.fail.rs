//@ check-fail
//@ diagnostic-span: 5..34
use jillclimb_heap::{ForInId, ForInScan, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};

pub fn step<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, a: ForInId, b: ForInId,
    peer: &mut Budget,
) -> Result<(), Fault<H::Error>> {
    let first = ForInScan::open(heap, a)?.ok_or(Fault::InvalidState)?;
    let mut second = ForInScan::open(heap, b)?.ok_or(Fault::InvalidState)?;
    // copy
    let mut batch = second.stage(host, budget, heap)?;
    let (meter, arena) = batch.read();
    core::mem::swap(meter, peer);
    //~^ ERROR E0277
    batch.commit(None)?;
    Ok(())
}
