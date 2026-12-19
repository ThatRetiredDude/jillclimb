//@ check-fail
//@ diagnostic-span: 17..49
use jillclimb_extension::ExtensionHost;
use jillclimb_heap::Heap;
use jillclimb_host_roots::Retain;
use jillclimb_policy::Budget;
pub fn preflight<H: ExtensionHost>(
    heap: &Heap<H>, budget: &Budget, roots: &dyn Retain<H::Error>,
) {
    if let Ok(binding) = roots.binding() {
        let _ = heap.bind_roots(budget, binding);
        //~^ ERROR E0596
    }
}
