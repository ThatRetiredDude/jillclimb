//@ check-fail
//@ diagnostic-span: 13..32
use jillclimb_bytecode::{Assembly, CodeHost};
pub fn publish<H: CodeHost>(staged: Assembly<'_, H>) {
    let _ = staged.image.keep();
    //~^ ERROR E0616
}
