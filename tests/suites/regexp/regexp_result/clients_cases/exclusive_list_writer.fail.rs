//@ check-fail
//@ diagnostic-span: 5..40
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp_result::List;

fn retry<H: HeapHost>(
    list: &List, host: &H, budget: &mut Budget, heap: &mut Heap<H>,
) -> Result<(), Fault<H::Error>> {
    let writer = list.write(host, budget, heap)?;
    let _ = heap.batch(); drop(writer);
    //~^ ERROR E0499
    let _retry = list.write(host, budget, heap)?;
    Ok(())
}
