//@ check-fail
//@ diagnostic-span: 13..40
use jillclimb_compile_permission::{StringCompilationHost, authorize};
use jillclimb_guest_source::DynamicHost;
use jillclimb_policy::{Budget, Cancellation};
pub fn permission<P: Cancellation + StringCompilationHost, H: Cancellation + DynamicHost>(
    grant: &P, _storage: &H, budget: &mut Budget,
) {
    let _ = authorize(_storage, budget);
    //~^ ERROR E0277
}
