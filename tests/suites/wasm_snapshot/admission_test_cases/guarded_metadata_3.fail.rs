//@ check-fail
//@ diagnostic-span: 18..70
use willclimb::{Host, Module, module::ReadError};
pub fn count<H: Host>(module: &Module<H>, host: &H) -> Option<usize> {
    match module.metadata_for(host) {
        Ok(m) => { let _: willclimb::module::CheckedImage = m; None },
        //~^ ERROR E0308
        Err(ReadError::Extent) => None,
        Err(ReadError::Cancelled) => None,
    }
}
