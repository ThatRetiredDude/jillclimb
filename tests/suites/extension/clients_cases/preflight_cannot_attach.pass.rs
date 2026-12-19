//@ check-pass
use jillclimb_extension::ExtensionHost;
use jillclimb_heap::Heap;
use jillclimb_host_roots::Retain;
use jillclimb_policy::Budget;
pub fn preflight<H: ExtensionHost>(
    heap: &Heap<H>, budget: &Budget, roots: &dyn Retain<H::Error>,
) {
    if let Ok(binding) = roots.binding() {
        let _ = heap.check_roots(budget, &binding);
    }
}
