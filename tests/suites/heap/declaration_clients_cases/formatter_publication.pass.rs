//@ check-pass
use jillclimb_heap::{FormatBinding, HeapHost};
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(edit: FormatBinding<'_, H>, other: ObjectId) {
    let _ = edit.commit();
}
