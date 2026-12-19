//@ check-fail
//@ diagnostic-span: 13..26
use jillclimb_iterator_builtin::Resume;
pub fn replace(a: &mut Resume, b: &Resume) {
    *a = *b;
    let _ = &mut a.owner;
    //~^ ERROR E0616
}
