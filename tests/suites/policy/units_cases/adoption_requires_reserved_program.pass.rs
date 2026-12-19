//@ check-pass
use jillclimb_bytecode::ReservedProgram;
use jillclimb_programs::{Programs, ProgramHost};
pub fn publish<H: ProgramHost>(host: &H, programs: &mut Programs<H>,
    image: ReservedProgram<'_, H::BytecodeBuffer>) {
    drop(programs.adopt(host, image));
}
