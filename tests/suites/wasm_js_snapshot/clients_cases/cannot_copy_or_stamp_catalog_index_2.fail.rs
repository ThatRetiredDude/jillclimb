//@ check-fail
//@ diagnostic-span: 5..57
use willclimb::{Module, module::CatalogHost};
pub fn keep<H: CatalogHost>(module: Module<H>, other: &mut Module<H>) {
    other.code.assign_slot(*module.code.slot().unwrap());
    //~^ ERROR E0616
    //~| ERROR E0616
    let _ = module.retain(0, |_| Err(()));
}
