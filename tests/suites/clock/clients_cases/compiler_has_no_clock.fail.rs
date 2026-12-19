//@ check-fail
//@ diagnostic-span: 16..67
use jillclimb::{Clock, ParseHost};
pub fn request<H: ParseHost>(host: &H) { let _ = host.utc_millis(); }
//~^ ERROR E0599
