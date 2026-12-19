//@ check-pass
use jillclimb::Entropy;
pub fn request<H: Entropy>(host: &H) { let _ = host.random_bits(); }
