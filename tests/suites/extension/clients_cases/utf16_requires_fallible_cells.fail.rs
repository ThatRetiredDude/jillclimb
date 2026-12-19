//@ check-fail
//@ diagnostic-span: 21..56
use jillclimb_extension::{ExtensionHost, NativeCall};
async fn copy<H: ExtensionHost>(call: &mut NativeCall<'_, H>) {
    let cells = [Ok(0xd800u16), Err(1)].into_iter();
    let _copy = call.utf16(cells.filter(Result::is_ok));
    //~^ ERROR E0277
}
