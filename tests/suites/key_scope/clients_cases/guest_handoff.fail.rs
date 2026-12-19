//@ check-fail
//@ diagnostic-span: 26..53
use jillclimb_call::CallStep;
use jillclimb_heap::{HeapHost, Keys};
use jillclimb_key_scope::KeyScope;
pub fn handoff<H: HeapHost>(scope: KeyScope<'_, H>, step: CallStep<Keys>) {
    let _ = scope.finish(Ok(step.map_resume(|_| ())));
    //~^ ERROR E0308
}
