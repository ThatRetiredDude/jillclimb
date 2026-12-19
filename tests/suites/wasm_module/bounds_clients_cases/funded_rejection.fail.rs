//@ check-fail
//@ diagnostic-span: 38..64
use willclimb::ModuleRejection;
pub fn reject() -> ModuleRejection { ModuleRejection::Cancelled }
//~^ ERROR E0599
