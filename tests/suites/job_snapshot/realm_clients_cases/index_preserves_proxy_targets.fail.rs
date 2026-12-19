//@ check-fail
//@ diagnostic-span: 13..58
use jillclimb_heap::{HeapHost, JobRealms, ObjectKind};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;

pub fn inspect<H: HeapHost>(
    index: &mut JobRealms<'_, H>,
    _host: &H,
    _budget: &mut Budget,
    id: ObjectId,
    _kind: ObjectKind,
) {
    let _ = index.replace_kind(_host, _budget, id, _kind);
    //~^ ERROR E0596
}
