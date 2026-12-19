//@ check-fail
//@ diagnostic-span: 25..64
use jillclimb_bytecode::{Function, FunctionId};
use jillclimb_environment::EnvironmentId;
use jillclimb_functions::Closure;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};

async fn publish<H: HeapHost + ProgramHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, table: &mut Programs<H>,
    code: CodeId, function: FunctionId, scope: EnvironmentId, _peer: Function,
) {
    if let Ok(closure) = Closure::capture(table, budget, code, function, scope) {
        let _ = closure.create(host, budget, heap, _peer, None).await;
        //~^ ERROR E0061
    }
}
