//@ check-fail
//@ diagnostic-span: 33..60
use jillclimb_heap::{Batch, FunctionHome, HeapHost};
use jillclimb_value::ObjectId;
pub fn finish<H:HeapHost>(batch: &mut Batch<'_,H>, class:ObjectId, target:ObjectId) {
    let _=batch.set_home(class, FunctionHome::Class(target));
    //~^ ERROR E0618
}
