//@ check-fail
//@ diagnostic-span: 18..32
use willclimb::{Host, Module, module::ReadError};
pub fn count<H: Host>(module: &Module<H>, host: &H) -> Option<usize> {
    match module.metadata_for() {
    //~^ ERROR E0061
        Ok(m) => Some(m.view().imports.len()),
        Err(ReadError::Extent) => None,
        Err(ReadError::Cancelled) => None,
    }
}
