//@ check-fail
//@ diagnostic-span: 27..46
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_heap::HeapHost;
use jillclimb_typed_write::{Target, Update};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;
pub fn finish<H: HeapHost + BufferHost + BigIntHost>(
    state: &mut Views<'_, H>, checked: Target, raw: ObjectId, values: &[Value]
) {
    let _ = checked.id(state);
    let pending = Update::Prefix(Target(raw), values).finish(state);
    //~^ ERROR E0423
    drop(pending);
}
