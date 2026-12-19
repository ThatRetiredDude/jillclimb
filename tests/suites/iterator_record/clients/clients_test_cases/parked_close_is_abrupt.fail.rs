//@ check-fail
//@ diagnostic-span: 28..46
use jillclimb_array_from::After;
pub fn choose() -> After { After::CloseReturn }
//~^ ERROR E0599
