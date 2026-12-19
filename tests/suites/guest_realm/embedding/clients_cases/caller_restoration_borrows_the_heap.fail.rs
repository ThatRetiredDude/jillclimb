//@ check-fail
//@ diagnostic-span: 5..70
use jillclimb_cursor::ConstructError;
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Fault;
use jillclimb_vm_call::{Activation, Flow};

fn reject<H: HeapHost>(
    frame: &Activation,
    heap: &mut Heap<H>,
    scopes: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    reason: ConstructError,
) -> Result<Flow, Fault<H::Error>> {
    let caller = frame.activate(heap, scopes)?;
    frame.activate(heap, scopes)?; Ok(caller.construct_error(reason))
    //~^ ERROR E0499
}
