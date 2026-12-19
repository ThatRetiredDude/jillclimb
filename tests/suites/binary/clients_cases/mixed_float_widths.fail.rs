//@ check-fail
//@ diagnostic-span: 30..56
pub fn round(n: f64) -> f64 {
    climb_float::decode_half(climb_float::encode_single(n))
    //~^ ERROR E0308
}
