//@ check-fail
//@ diagnostic-span: 13..37
use jillclimb_lower_core::{Emitter, Pass, ScopeEntry, ScopeExit, Slot, Task};

pub fn cleanup<W: Emitter, F: Slot<Task>>(pass: &mut Pass<'_, W, F>) {
    let Ok(exit) = pass.enter_scope(ScopeEntry::Lexical) else { return };
    let exit: ScopeExit = exit;
    let _ = ScopeExit(()).emit(pass);
    //~^ ERROR E0423
}
