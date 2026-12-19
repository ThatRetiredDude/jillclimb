//@ check-pass
use jillclimb::Clock;
pub fn request<H: Clock>(host: &H) { let _ = host.utc_millis(); }
