//@ check-pass
pub fn emit(out: jillclimb_utf16::PointWriter<'_, '_>) {
    let _ = jillclimb_normalize::Form::Nfc.emit(&[], out, || Ok::<_, ()>(()));
}
