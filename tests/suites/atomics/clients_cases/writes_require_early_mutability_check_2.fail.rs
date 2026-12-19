//@ check-fail
//@ diagnostic-span: 5..16
use jillclimb_atomics::{Array, Modify};
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_heap::HeapHost;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

pub async fn client<H: BigIntHost + BufferHost + HeapHost>(
    state: &mut Views<'_, H>,
    receiver: Value,
) -> Option<()> {
    let a = Array::write(state, receiver).ok()?.at(0)?;
    let b = Array::wait(state, receiver).ok()?.at(0)?;
    let read = Array::read(state, receiver).ok()?.at(0)?;
    read.load(state).await.ok()?;
    a.store(state, Value::Number(1.0)).await.ok()?;
    read.modify(state, Modify::Add(1)).await.ok()?;
    //~^ ERROR E0599
    let address = b.address(state).ok()?;
    let _ = address.buffer(state.host, state.heap, state.buffers).ok()?;
    let _ = address.width();
    Some(())
}
