//@ check-pass
use jillclimb::{ExtensionHost, IsolatedShared};

fn data<H:ExtensionHost>(buffer: &IsolatedShared<'_,H>) {
    let _: &[u8] = buffer.bytes().ok().unwrap();
}
