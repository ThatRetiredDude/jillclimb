//@ check-fail
//@ diagnostic-span: 22..78
use willclimb::module::{Access, MemArg};
use willclimb_memory::Pending;
pub fn memory(arg: MemArg, op: Access) {
    let _ = Pending::pop(willclimb::module::opcode::MEMORY_ATOMIC_NOTIFY, arg, || Err(willclimb::Trap::InvalidState));
    //~^ ERROR E0308
}
