//@ check-pass
use jillclimb_iterator_builtin::Resume;
pub fn replace(a: &mut Resume, b: &Resume) {
    *a = *b;
    let _ = &mut *a;
}
