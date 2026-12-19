//@ check-fail
//@ diagnostic-span: 5..11
use jillclimb_json::Raw;
pub fn token(s: &[u16]) -> Raw<'_> {
    Raw(s)
    //~^ ERROR E0423
}
