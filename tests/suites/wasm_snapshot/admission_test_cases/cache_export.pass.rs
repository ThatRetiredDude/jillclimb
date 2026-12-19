//@ check-pass
use willclimb::{Host, Module, export_cache};
pub fn save<H: Host>(module: &Module<H>) {
    let metadata = module.metadata().unwrap();
    let _ = export_cache(&metadata);
}
