//@ check-fail
//@ diagnostic-span: 16..88
use jillclimb_descriptor_read::{Intercept, Read};
pub fn request(next: jillclimb_descriptor_read::Resume) -> Read { Read::Intercept(next) }
//~^ ERROR E0308
