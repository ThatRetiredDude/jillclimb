//@ check-fail
//@ diagnostic-span: 1..35
use jillclimb_weak_builtin::Constructor;
pub fn resume(valid: Constructor, target: jillclimb_weak_cell::Target) -> Constructor {
    Constructor::Reference(target)
    //~^ ERROR E0599
}
