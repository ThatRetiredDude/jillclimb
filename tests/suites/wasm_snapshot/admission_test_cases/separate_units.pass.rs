//@ check-pass
use willclimb::{Host, Module, module::{Definitions, MemoryPages}};
pub fn memories<H:Host>(module: &Module<H>) -> &Definitions<MemoryPages> {
    module.defined_memories()
}
