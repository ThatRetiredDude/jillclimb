//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::ObjectId;
pub fn inspect<H: HeapHost>(host: &H, budget: &mut Budget,
     heap: &mut OwnedHeap<H>, _peer: &mut OwnedHeap<H>, id: ObjectId,
     _gc: &mut jillclimb_gc::Gc<'_>)
     -> Result<(), Fault<H::Error>> {
    if let Some(flags) = jillclimb_regexp_get::native_flags(host, budget, heap, id)? {
        let _ = flags.units()?;
        core::mem::swap(heap, _peer);
    }
    Ok(())
}
