//@ check-fail
//@ diagnostic-span: 5..59
use jillclimb_extension::{Completion, ExtensionHost, HostResult, Response};

pub fn apply<H: ExtensionHost>(response: Response, _raw: HostResult<'_,H>) -> Completion {
    Response(Completion::CollectGarbage).into_completion()
    //~^ ERROR E0423
}
