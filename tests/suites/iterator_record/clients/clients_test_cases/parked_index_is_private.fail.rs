//@ check-fail
//@ diagnostic-span: 37..47
use jillclimb_array_from::Parked;
pub fn check(copy:Parked) { let _ = copy.index; }
//~^ ERROR E0616
