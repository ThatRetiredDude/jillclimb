//@ check-fail
//@ diagnostic-span: 17..45
use jillclimb_host_roots::{HandleId, OwnedValue, RootHost, Roots, service};
use jillclimb_policy::Account;
pub fn pin<H: RootHost>(roots: &Roots<'_, H>, id: HandleId,
                        root: OwnedValue<'_>, other: Account) {
    let _ = other;
    if let Ok(callee) = roots.pending_service(id) {
        let _ = roots.restored_service(id, callee);
        let _ = service(root, other, callee);
        //~^ ERROR E0061
    }
}
