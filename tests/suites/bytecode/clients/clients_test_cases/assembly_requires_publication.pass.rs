//@ check-pass
use jillclimb_bytecode::{Assembly, CodeHost};
pub fn publish<H: CodeHost>(staged: Assembly<'_, H>) {
    let _ = staged.finish();
}
