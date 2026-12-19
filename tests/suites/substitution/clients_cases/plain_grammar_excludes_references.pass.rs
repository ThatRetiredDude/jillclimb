//@ check-pass
use jillclimb_substitution::{Piece, Template};
pub fn read(input: &[u16]) -> Option<Piece<core::convert::Infallible>> {
    Template::plain().next(input, || Ok::<_, ()>(())).unwrap()
}
