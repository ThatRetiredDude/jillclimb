//@ check-fail
//@ diagnostic-span: 12..45
use jillclimb_normalize::{Error, Form};
pub fn render(out: jillclimb_utf16::PointWriter<'_, '_>) {
    let result = Form::Nfc.emit(&[65, 0x30a], out, || Ok::<_, ()>(()));
    let _: Result<usize, Error<()>> = result;
    //~^ ERROR E0308
}
