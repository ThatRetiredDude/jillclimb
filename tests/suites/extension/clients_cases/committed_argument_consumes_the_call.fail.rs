//@ check-fail
//@ diagnostic-span: 13..80
use jillclimb_extension::{ExtensionHost, HostCall};
pub fn commit<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.return_committed_argument(0); let _ = call.return_argument(1);
    //~^ ERROR E0382
}
