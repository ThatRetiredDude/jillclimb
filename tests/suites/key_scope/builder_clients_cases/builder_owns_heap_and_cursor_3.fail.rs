//@ check-fail
//@ diagnostic-span: 13..29
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_key_scope::{BuildingKeys, KeyScope};
pub fn finish<H: HeapHost>(mut list: BuildingKeys<'_, H>, frame: KeyScope<'_, H>) {
    let (_, heap) = list.read();
    let _ = heap.has_work();
    let _ = frame.transfer();
    //~^ ERROR E0599
}
