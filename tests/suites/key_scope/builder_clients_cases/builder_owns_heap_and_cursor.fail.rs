//@ check-fail
//@ diagnostic-span: 13..44
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_key_scope::{BuildingKeys, KeyScope};
pub fn finish<H: HeapHost>(mut list: BuildingKeys<'_, H>, frame: KeyScope<'_, H>) {
    let (_, heap) = list.read();
    let _ = { let _: &mut Heap<H> = heap; };
    //~^ ERROR E0308
    let _ = list.transfer();
}
