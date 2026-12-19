//@ check-fail
//@ diagnostic-span: 5..63
use jillclimb::{ExtensionHost, IsolatedShared, SharedId};

fn examine<H:ExtensionHost>(buffer: IsolatedShared<'_,H>) {
    let data = buffer.bytes().ok().unwrap();
    let _ = data.len();
    let _ = buffer.bind(SharedId::new(1)); let _ = data.len();
    //~^ ERROR E0505
}
