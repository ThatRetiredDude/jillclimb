//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_heap::{FormatBinding, HeapHost};
use jillclimb_value::ObjectId;
pub fn publish<H: HeapHost>(edit: FormatBinding<'_, H>, other: ObjectId) {
    let _ = edit.commit(); let _ = edit.commit();
    //~^ ERROR E0382
}
