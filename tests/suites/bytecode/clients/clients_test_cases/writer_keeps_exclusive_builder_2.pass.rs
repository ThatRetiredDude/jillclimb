//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost, Forward};
pub fn swap<H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>, c: &mut Builder<H>) {
    a.writer(|mut w| {
        let Ok(patch) = w.forward(Forward::Jump) else { return };
        core::mem::swap(b, c);
        let _ = w.patch(patch, w.current());
    });
}
