//@ check-pass
use willclimb::{Module, module::CatalogHost};
pub fn keep<H: CatalogHost>(module: Module<H>, other: &mut Module<H>) {
    let _ = other.catalog_id() == module.catalog_id();
    let _ = module.retain(0, |_| Err(()));
}
