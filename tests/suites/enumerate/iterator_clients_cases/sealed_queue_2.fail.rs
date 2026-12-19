//@ check-fail
//@ diagnostic-span: 10..29
use jillclimb_heap::{ForInId, ForInScan, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};

pub fn step<H: HeapHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, a: ForInId, b: ForInId,
    peer: &mut Budget,
) -> Result<(), Fault<H::Error>> {
    let first = ForInScan::open(heap, a)?.ok_or(Fault::InvalidState)?;
    let mut second = ForInScan::open(heap, b)?.ok_or(Fault::InvalidState)?;
    let object = first.saved().object.ok_or(Fault::InvalidState)?;
         let step = first.stage(host, budget, heap)?;
         drop(step.capture(object));
         step.commit(None)?;
         //~^ ERROR E0382
    let mut batch = second.stage(host, budget, heap)?;
    let (meter, arena) = batch.read();
    arena.check_payer(meter)?;
    batch.commit(None)?;
    Ok(())
}
