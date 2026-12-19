//@ check-pass
use jillclimb_json::Raw;
pub fn token(s: &[u16]) -> Raw<'_> {
    jillclimb_json::raw(s, || Ok::<_, ()>(())).unwrap()
}
