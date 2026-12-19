//@ check-fail
//@ diagnostic-span: 13..39
pub fn render(span: jillclimb_bytecode::SourceSpan<'_>) {
    let _ = str::from_utf8(span.bytes);
    //~^ ERROR E0616
}
