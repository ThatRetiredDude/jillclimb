//@ check-pass
use willclimb::{Binding, Host, ImportGrant, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> Option<ImportGrant<'a>> {
    store.grant_host(1)
}
