//@ check-fail
//@ diagnostic-span: 32..52
pub fn scan(text: jillclimb_utf16::SourceText<'_>) {
    let _ = jillclimb_literal::scan(text.spelling);
    //~^ ERROR E0308
}
