//@ check-pass
use willclimb::module::{Access, MemArg};
use willclimb_memory::Pending;
pub fn memory(arg: MemArg, op: Access) {
    let _ = Pending::pop(op, arg, || Err(willclimb::Trap::InvalidState));
}
