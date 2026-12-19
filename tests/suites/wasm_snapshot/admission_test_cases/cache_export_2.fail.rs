//@ check-fail
//@ diagnostic-span: 20..33
use willclimb::{Host, Module, export_cache};
pub fn save<H: Host>(module: &Module<H>) {
    let metadata = module.view();
    //~^ ERROR E0599
    let _ = export_cache(&metadata);
}
