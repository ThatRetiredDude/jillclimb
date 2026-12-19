//@ check-fail
//@ diagnostic-span: 9..33
use jillclimb_heap::{Batch, HeapHost};
use jillclimb_policy::Budget;
fn install<H: HeapHost>(host: &H, budget: &mut Budget, batch: Batch<'_, H>) {
    match jillclimb_bootstrap::populate(host, budget, batch, std::num::NonZeroU32::MIN) {
        Ok(ready) => ready.commit(),
        Err(_) => batch.commit(),
        //~^ ERROR E0382
    }
}
