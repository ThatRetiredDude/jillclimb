//@ check-fail
//@ diagnostic-span: 20..38
use willclimb::{Module, module::CatalogHost};
pub fn keep<H: CatalogHost>(module: Module<H>, other: &mut Module<H>) {
    let _ = other.catalog_id() == module.catalog_id();
    let _ = module.with_catalog_id(0);
    //~^ ERROR E0599
}
