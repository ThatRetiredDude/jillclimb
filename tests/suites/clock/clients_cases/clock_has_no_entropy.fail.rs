//@ check-fail
//@ diagnostic-span: 46..64
use jillclimb::Clock;
pub fn request<H: Clock>(host: &H) { let _ = host.random_bits(); }
//~^ ERROR E0599
