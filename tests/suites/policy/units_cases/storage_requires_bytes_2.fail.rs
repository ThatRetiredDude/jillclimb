//@ check-fail
//@ diagnostic-span: 22..46
use jillclimb_bytecode::Program;
use jillclimb_policy::{Reservation, live};
use jillclimb_programs::{Programs, ProgramHost};
pub fn publish<H: ProgramHost>(host: &H, programs: &mut Programs<H>,
    code: Program<H::BytecodeBuffer>, guard: Reservation<'_>, _other: Reservation<'_, live::Frames>) {
    let image = code.with_reservation(_other).unwrap();
    //~^ ERROR E0308
    drop(programs.adopt(host, image));
}
