//@ check-fail
//@ diagnostic-span: 17..86
use jillclimb_error_builtin::Resume;
pub fn ordinary(next: Resume<jillclimb_error_builtin::Collection>) -> Resume { next }
//~^ ERROR E0308
