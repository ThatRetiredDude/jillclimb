//@ check-fail
//@ diagnostic-span: 48..65
use jillclimb::Entropy;
pub fn request<H: Entropy>(host: &H) { let _ = host.utc_millis(); }
//~^ ERROR E0599
