//@ check-fail
//@ diagnostic-span: 9..60
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::ObjectId;
pub fn inspect<H: HeapHost>(host: &H, budget: &mut Budget,
     heap: &mut OwnedHeap<H>, _peer: &mut OwnedHeap<H>, id: ObjectId,
     _gc: &mut jillclimb_gc::Gc<'_>)
     -> Result<(), Fault<H::Error>> {
    if let Some(flags) = jillclimb_regexp_get::native_flags(host, budget, heap, id)? {
        let _ = heap.gc_roots(_gc); let _ = flags.units()?;
        //~^ ERROR E0499
        let _ = heap.gc_roots(_gc);
    }
    Ok(())
}
