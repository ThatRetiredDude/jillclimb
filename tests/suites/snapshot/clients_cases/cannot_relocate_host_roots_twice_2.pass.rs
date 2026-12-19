//@ check-pass
use jillclimb_host_roots::{RootHost, StagedRoots};
pub fn commit<H: RootHost>(staged: StagedRoots<'_, '_, '_, H>) {
    let _ = staged.commit();
}
