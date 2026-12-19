//@ check-fail
//@ diagnostic-span: 13..42
use willclimb::{Host, Module, export_cache};
pub fn save<H: Host>(module: &Module<H>) {
    let metadata = module.metadata().unwrap();
    let _ = export_cache(metadata.view());
    //~^ ERROR E0308
}
