//@ check-pass
pub fn round(n: f64) -> f64 {
    climb_float::decode_half(climb_float::encode_half(n))
}
