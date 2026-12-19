//@ check-pass
use jillclimb_call::CallStep;
use jillclimb_heap::HeapHost;
use jillclimb_key_scope::{KeyOwner, KeyScope};
pub fn resume<H: HeapHost, R: KeyOwner, S: KeyOwner>(
    scope: KeyScope<'_, H, R>, step: CallStep<R>, _other: S
) {
    let _ = scope.finish(Ok(step));
}
