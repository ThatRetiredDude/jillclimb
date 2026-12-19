//@ check-pass
use jillclimb_language_tag::{LanguageTag, Work};
pub fn parse(text: &[u16], fuel: &mut impl Work<Error = ()>) {
    let _ = LanguageTag::parse_with(text, fuel);
}
