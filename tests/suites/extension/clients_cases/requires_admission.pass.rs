//@ check-pass
use jillclimb_extension::{Completion, ExtensionHost, HostResult, Response};

pub fn apply<H: ExtensionHost>(response: Response, _raw: HostResult<'_,H>) -> Completion {
    response.into_completion()
}
