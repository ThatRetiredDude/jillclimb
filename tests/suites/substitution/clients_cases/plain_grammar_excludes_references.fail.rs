//@ check-fail
//@ diagnostic-span: 5..68
use jillclimb_substitution::{Piece, Template};
pub fn read(input: &[u16]) -> Option<Piece<core::convert::Infallible>> {
    Template::new(1, true).next(input, || Ok::<_, ()>(())).unwrap()
    //~^ ERROR E0308
}
