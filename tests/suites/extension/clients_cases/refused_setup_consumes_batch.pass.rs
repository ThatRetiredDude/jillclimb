//@ check-pass
use jillclimb_extension::RealmSetup;
use jillclimb_heap::{Batch, HeapHost};
use jillclimb_policy::Budget;
fn install<H: HeapHost>(setup: &RealmSetup, host: &H, budget: &mut Budget, batch: Batch<'_, H>) {
    match setup.install(host, budget, batch) {
        Ok((ready, _)) => ready.commit(),
        Err(_) => (),
    }
}
