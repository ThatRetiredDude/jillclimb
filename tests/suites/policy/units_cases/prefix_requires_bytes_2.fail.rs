//@ check-fail
//@ diagnostic-span: 13..56
use jillclimb_heap_storage::{Metered, Storage};
use jillclimb_policy::{Budget, Host, Reservation};
pub async fn replace<H: Host>(host: &H, guard: &mut Reservation<'_>,
    _budget: &mut Budget, dst: &mut Storage<[u8; 2]>, src: &Storage<[u8; 2]>,
    _paid: &mut Metered<[u8; 2]>, _source: &Metered<[u8; 2]>) {
    let _ = _paid.copy_prefix_from(host, guard, _source, 1).await;
    //~^ ERROR E0599
}
