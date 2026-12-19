//@ check-fail
//@ diagnostic-span: 16..68
use jillclimb::{Entropy, ParseHost};
pub fn request<H: ParseHost>(host: &H) { let _ = host.random_bits(); }
//~^ ERROR E0599
