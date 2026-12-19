//@ check-fail
//@ diagnostic-span: 5..54
use jillclimb_host_roots::{RootHost, StagedRoots};
pub fn commit<H: RootHost>(staged: StagedRoots<'_, '_, '_, H>) {
    let _ = staged.commit(); let _ = staged.commit();
    //~^ ERROR E0382
}
