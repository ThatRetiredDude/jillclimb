//@ check-pass
use jillclimb_lower_core::{Emitter, Pass, Slot, Task};
pub fn token<W: Emitter, F: Slot<Task>>(pass: &Pass<'_, W, F>, node: jillclimb_syntax::Node) {
    if let Ok(literal) = pass.regexp_literal(node) {
        let _ = literal.letters();
    }
}
