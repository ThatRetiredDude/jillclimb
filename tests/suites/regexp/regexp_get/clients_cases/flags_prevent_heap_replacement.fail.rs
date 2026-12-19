//@ check-fail
//@ diagnostic-span: 9..62
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::ObjectId;
pub fn inspect<H: HeapHost>(host: &H, budget: &mut Budget,
     heap: &mut OwnedHeap<H>, _peer: &mut OwnedHeap<H>, id: ObjectId,
     _gc: &mut jillclimb_gc::Gc<'_>)
     -> Result<(), Fault<H::Error>> {
    if let Some(flags) = jillclimb_regexp_get::native_flags(host, budget, heap, id)? {
        core::mem::swap(heap, _peer); let _ = flags.units()?;
        //~^ ERROR E0499
        core::mem::swap(heap, _peer);
    }
    Ok(())
}
