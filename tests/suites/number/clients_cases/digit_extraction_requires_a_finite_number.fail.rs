//@ check-fail
//@ diagnostic-span: 40..60
use jillclimb_number::{exact, Finite};
pub fn digits(value: Finite) { let _ = exact(f64::INFINITY, &mut [0; 17]); }
//~^ ERROR E0308
