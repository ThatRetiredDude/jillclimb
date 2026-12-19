//@ check-fail
//@ diagnostic-span: 1..9
use jillclimb_jobs::Resolver;
use jillclimb_promise_objects::DisposalOutput;
pub fn take(output: DisposalOutput, pair: Resolver) -> DisposalOutput {
    let _ = pair;
    pair
    //~^ ERROR E0308
}
