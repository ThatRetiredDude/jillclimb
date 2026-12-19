//@ check-fail
//@ diagnostic-span: 18..65
use jillclimb_bytecode::Function;
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_functions::{Construction, Invocation};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Host};
use jillclimb_programs::{ProgramHost, Programs};

async fn enter<H>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, scopes: &mut Environments<H>,
    table: &Programs<H>, call: Invocation<Construction>, _peer: Function,
) where H: HeapHost + ProgramHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> {
    let _ = call.enter(host, budget, heap, scopes, table, _peer).await;
    //~^ ERROR E0061
}
