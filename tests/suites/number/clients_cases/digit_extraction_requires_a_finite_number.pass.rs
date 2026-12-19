//@ check-pass
use jillclimb_number::{exact, Finite};
pub fn digits(value: Finite) { let _ = exact(value, &mut [0; 17]); }
