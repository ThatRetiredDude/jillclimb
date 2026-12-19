//@ check-pass
use jillclimb::{Entropy, ParseHost};
pub fn request<H: Entropy>(host: &H) { let _ = host.random_bits(); }
