//@ check-fail
//@ diagnostic-span: 5..69
use jillclimb_extension::{ExtensionHost, Forwarded, HostCall, HostResult};
fn echo<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.throw_argument(0); call.return_argument(1).unwrap()
    //~^ ERROR E0382
}
