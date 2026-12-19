//@ check-fail
//@ diagnostic-span: 44..63
pub fn emit(out: jillclimb_utf16::PointWriter<'_, '_>) {
    let _ = jillclimb_normalize::Form::Nfc.emit(&[], |_| None, || Ok::<_, ()>(()));
    //~^ ERROR E0308
}
