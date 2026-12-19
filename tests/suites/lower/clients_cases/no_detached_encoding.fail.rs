//@ check-fail
//@ diagnostic-span: 13..40
use jillclimb_lower_core::{Emitter, Pass, Slot, Task};
pub fn token<W: Emitter, F: Slot<Task>>(pass: &Pass<'_, W, F>, node: jillclimb_syntax::Node) {
    let _ = pass.encoding().text("abc");
    //~^ ERROR E0599
}
