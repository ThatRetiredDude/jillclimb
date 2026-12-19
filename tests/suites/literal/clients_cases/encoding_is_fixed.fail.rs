//@ check-fail
//@ diagnostic-span: 20..80
pub fn cooked(token: jillclimb_literal::Token<'_>) -> Option<u16> {
    token.cooked()?.with_encoding(jillclimb_utf16::SourceEncoding::Utf8).next()
    //~^ ERROR E0599
}
