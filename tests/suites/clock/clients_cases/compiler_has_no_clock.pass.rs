//@ check-pass
use jillclimb::{Clock, ParseHost};
pub fn request<H: Clock>(host: &H) { let _ = host.utc_millis(); }
