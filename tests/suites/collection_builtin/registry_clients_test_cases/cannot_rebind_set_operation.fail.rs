//@ check-fail
//@ diagnostic-span: 1..27
use jillclimb_set_operation::Resume;
pub fn keep(valid: Resume) -> Resume {
    let _ = valid.0; valid
    //~^ ERROR E0616
}
