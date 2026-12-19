//@ check-pass
use jillclimb_heap::{Batch, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, PrivateId};

fn install<H: HeapHost>(batch: Batch<'_, H>, h: &H, b: &mut Budget,
                         class: ObjectId, key: PrivateId, id: ObjectId) {
    let _ = batch.define_private_method(h, b, class, key, jillclimb_heap::PrivateDeclaration::Method(id), false);
}
