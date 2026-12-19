//@ check-fail
//@ diagnostic-span: 5..74
use jillclimb_bytecode::ReservedProgram;
use jillclimb_programs::{Programs, ProgramHost};
pub fn publish<H: ProgramHost>(host: &H, programs: &mut Programs<H>,
    image: ReservedProgram<'_, H::BytecodeBuffer>) {
    drop(programs.adopt(host, image)); drop(programs.adopt(host, image));
    //~^ ERROR E0382
}
