//@ check-pass
pub fn emit(buffer: &mut [u16]) {
    let mut tail = &mut *buffer;
    let mut out = jillclimb_utf16::PointWriter::new(&mut tail);
    if let Some(mut starter) = out.append('a'.into()) {
        let _ = out.append('x'.into());
        let _ = starter.replace('á');
    }
}
