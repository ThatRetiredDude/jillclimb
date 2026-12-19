//@ check-fail
//@ diagnostic-span: 5..45
pub fn identifier(chars: &mut core::str::Chars<'_>) -> Option<char> {
    jillclimb_literal::unicode_escape(chars)
    //~^ ERROR E0308
}
