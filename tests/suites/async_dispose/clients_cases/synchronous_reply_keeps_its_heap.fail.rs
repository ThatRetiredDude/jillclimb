//@ check-fail
//@ diagnostic-span: 43..73
use jillclimb_disposable_builtin::Resume;
pub fn forward(pending: Resume) -> Resume { let _ = pending.0; pending }
//~^ ERROR E0616
