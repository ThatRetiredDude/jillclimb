//@ check-fail
//@ diagnostic-span: 5..23
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_data_access::{Getter, Setter};
use jillclimb_heap::HeapHost;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

pub fn client<H: BigIntHost + BufferHost + HeapHost>(
    state: &mut Views<'_, H>,
    getter: Getter,
    setter: Setter,
) -> Option<()> {
    getter.get(state, 0).ok()?;
    Setter(getter).set(state, 0, Value::Number(1.0)).ok()
    //~^ ERROR E0423
}
