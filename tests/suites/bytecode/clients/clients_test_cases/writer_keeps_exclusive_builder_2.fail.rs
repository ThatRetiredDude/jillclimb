//@ check-fail
//@ diagnostic-span: 20..38
use jillclimb_bytecode::{Builder, CodeHost, Forward};
pub fn swap<H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>, c: &mut Builder<H>) {
    a.writer(|mut w| {
        let Ok(patch) = w.forward(Forward::Jump) else { return };
        core::mem::swap(w.builder, c);
        //~^ ERROR E0616
        let _ = w.patch(patch, w.current());
    });
}
