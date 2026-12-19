//@ check-fail
//@ diagnostic-span: 9..52
use jillclimb_extension::{ExtensionHost, HostBinding, initializer};
use jillclimb_heap::Heap;
use jillclimb_policy::Budget;
use jillclimb_host_roots::{Roots, RootHost};
pub async fn prepare<H: ExtensionHost + RootHost>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>,
    roots: &Roots<'_, H>, name: &str, binding: HostBinding,
) {
    let Some(binding) = binding.initializer() else { return };
    if let Ok(prepared) = initializer(host, budget, heap, roots, name, binding).await {
        let _ = budget.check(host); drop(prepared);
        //~^ ERROR E0499
    }
}
