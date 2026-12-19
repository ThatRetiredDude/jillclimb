//@ check-fail
//@ diagnostic-span: 5..28
use willclimb::{Host, Module, module::{Definitions, MemoryPages}};
pub fn memories<H:Host>(module: &Module<H>) -> &Definitions<MemoryPages> {
    module.defined_tables()
    //~^ ERROR E0308
}
