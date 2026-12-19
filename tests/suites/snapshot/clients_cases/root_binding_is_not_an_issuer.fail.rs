//@ check-fail
//@ diagnostic-span: 9..64
use jillclimb_host_roots::Retain;
use jillclimb_snapshot::HandleId;
pub fn check<E>(roots: &dyn Retain<E>, id: HandleId) {
    if let Ok(binding) = roots.binding() {
        let _ = jillclimb_snapshot::RootKey::new(&binding, id);
        //~^ ERROR E0308
    }
}
