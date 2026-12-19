//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost, Forward};
pub fn open<'a, H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>, text: &'a str) -> &'a str {
    a.writer(|mut first| {
        b.writer(|mut second| {
            let end = second.current();
            if let Ok(p) = first.forward(Forward::Jump) { let _ = first.patch(p, end); }
        });
        text
    })
}
