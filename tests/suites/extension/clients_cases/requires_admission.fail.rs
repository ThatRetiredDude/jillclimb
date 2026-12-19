//@ check-fail
//@ diagnostic-span: 5..22
use jillclimb_extension::{Completion, ExtensionHost, HostResult, Response};

pub fn apply<H: ExtensionHost>(response: Response, _raw: HostResult<'_,H>) -> Completion {
    apply(_raw, _raw)
    //~^ ERROR E0308
}
