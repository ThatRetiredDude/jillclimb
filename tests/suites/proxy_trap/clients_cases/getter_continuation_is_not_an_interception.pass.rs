//@ check-pass
use jillclimb_descriptor_read::{Intercept, Read};
pub fn request(next: Intercept) -> Read { Read::Intercept(next) }
