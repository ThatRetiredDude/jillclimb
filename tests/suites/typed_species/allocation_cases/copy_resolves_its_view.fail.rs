//@ check-fail
//@ diagnostic-span: 13..36
use jillclimb_heap_test_host::Local;
use jillclimb_typed_create::Layout;
use jillclimb_value::ObjectId;
use jillclimb_view_access::{Indexed, Views};
pub fn copy(layout: Layout, state: &mut Views<'_, Local>, id: ObjectId, raw: Indexed) {
    let _ = layout.copy(state, raw);
    //~^ ERROR E0308
}
