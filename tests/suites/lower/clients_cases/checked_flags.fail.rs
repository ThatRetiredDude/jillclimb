//@ check-fail
//@ diagnostic-span: 9..59
use jillclimb_lower_core::{Emitter, Pass, Slot, Task};
pub fn token<W: Emitter, F: Slot<Task>>(pass: &Pass<'_, W, F>, node: jillclimb_syntax::Node) {
    if let Ok(literal) = pass.regexp_literal(node) {
        let mut literal = literal; literal.letters = "uv";
        //~^ ERROR E0616
    }
}
