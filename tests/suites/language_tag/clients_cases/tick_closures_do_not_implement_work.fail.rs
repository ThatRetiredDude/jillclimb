//@ check-fail
//@ diagnostic-span: 13..63
use jillclimb_language_tag::{LanguageTag, Work};
pub fn parse(text: &[u16], fuel: &mut impl Work<Error = ()>) {
    let _ = LanguageTag::parse_with(text, &mut || fuel.tick());
    //~^ ERROR E0277
    //~| ERROR E0277
}
