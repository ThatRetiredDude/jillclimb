//@ check-fail
//@ diagnostic-span: 33..39
use jillclimb_heap::{Batch, FunctionHome, HeapHost};
use jillclimb_value::ObjectId;
pub fn finish<H:HeapHost>(batch: &mut Batch<'_,H>, class:ObjectId, target:ObjectId) {
    let _=batch.set_home(class, target);
    //~^ ERROR E0308
}
