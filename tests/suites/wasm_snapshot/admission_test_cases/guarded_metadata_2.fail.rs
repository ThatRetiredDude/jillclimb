//@ check-fail
//@ diagnostic-span: 11..84
use willclimb::{Host, Module, module::ReadError};
pub fn count<H: Host>(module: &Module<H>, host: &H) -> Option<usize> {
    match module.metadata_for(host).map_err(|e| match e { ReadError::Extent => e }) {
    //~^ ERROR E0004
        Ok(m) => Some(m.view().imports.len()),
        Err(ReadError::Extent) => None,
        Err(ReadError::Cancelled) => None,
    }
}
