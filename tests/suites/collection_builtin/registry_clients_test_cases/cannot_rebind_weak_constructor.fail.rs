//@ check-fail
//@ diagnostic-span: 1..32
use jillclimb_weak_builtin::Constructor;
pub fn keep(valid: Constructor) -> Constructor {
    let _ = valid.lookup; valid
    //~^ ERROR E0616
}
