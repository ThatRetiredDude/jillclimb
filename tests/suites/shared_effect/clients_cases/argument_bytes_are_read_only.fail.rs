//@ check-fail
//@ diagnostic-span: 5..53
use jillclimb::{ExtensionHost, IsolatedShared};

fn data<H:ExtensionHost>(buffer: &IsolatedShared<'_,H>) {
    let _: &mut [u8] = buffer.bytes().ok().unwrap();
    //~^ ERROR E0308
}
