//@ check-pass
use jillclimb_heap::HeapHost;
use jillclimb_key_scope::{KeyOwner, KeyScope};
pub fn publish<H: HeapHost, R: KeyOwner>(
    scope: jillclimb_key_scope::BuildingKeys<'_, H>, _other: KeyScope<'_, H, R>
) {
    let _ = scope.transfer();
}
