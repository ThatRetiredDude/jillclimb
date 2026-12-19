//@ check-fail
//@ diagnostic-span: 9..24
pub fn emit(buffer: &mut [u16]) {
    let mut tail = &mut *buffer;
    let mut out = jillclimb_utf16::PointWriter::new(&mut tail);
    if let Some(mut starter) = out.append('a'.into()) {
        buffer.fill(0);
        //~^ ERROR E0499
        let _ = starter.replace('á');
    }
}
