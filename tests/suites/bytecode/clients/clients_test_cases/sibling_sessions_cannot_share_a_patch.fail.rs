//@ check-fail
//@ diagnostic-span: 13..33
use jillclimb_bytecode::{Builder, CodeHost, Forward};
pub fn open<H: CodeHost>(builder: &mut Builder<H>) {
    let mut saved = None;
    builder.writer(|mut w| {
        if let Ok(patch) = w.forward(Forward::Jump) {
            saved = Some(patch);
            //~^ ERROR E0521
        }
    });
    builder.writer(|_| { let _ = saved.take(); });
}
