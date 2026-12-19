//@ check-pass
use jillclimb_host_roots::Retain;
use jillclimb_snapshot::HandleId;
pub fn check<E>(roots: &dyn Retain<E>, id: HandleId) {
    if let Ok(binding) = roots.binding() {
        let _ = (binding, id);
    }
}
