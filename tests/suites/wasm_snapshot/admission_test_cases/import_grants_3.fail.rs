//@ check-fail
//@ diagnostic-span: 5..19
use willclimb::{Binding, Host, ImportGrant, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> Option<ImportGrant<'a>> {
    Some(_binding)
    //~^ ERROR E0308
}
