//@ check-fail
//@ diagnostic-span: 23..50
use jillclimb_host_roots::Retain;
use jillclimb_policy::Budget;
use jillclimb_snapshot::RootKey;
pub fn callback<E>(roots: &dyn Retain<E>, budget: &mut Budget, key: RootKey) {
    if let Ok(value) = roots.resolve(key) {
        let _ = roots.own(&mut usize::MAX, value);
        //~^ ERROR E0308
    }
}
