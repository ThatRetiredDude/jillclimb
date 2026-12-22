//@ check-fail
//@ diagnostic-span: 5..32
use willclimb::{Binding, Host, ImportResolution, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> ImportResolution<'a> {
    store.grant_local(_binding)
    //~^ ERROR E0599
}
