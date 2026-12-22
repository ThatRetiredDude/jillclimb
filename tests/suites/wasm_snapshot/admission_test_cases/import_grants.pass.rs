//@ check-pass
use willclimb::{Binding, Host, ImportResolution, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> ImportResolution<'a> {
    store.grant_host(1)
}
