//@ check-fail
//@ diagnostic-span: 13..92
use jillclimb_extension::{ExtensionHost, HostCall, Immediate};
pub fn commit<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.return_committed(Immediate::Number(0.0)); let _ = call.return_argument(0);
    //~^ ERROR E0382
}
