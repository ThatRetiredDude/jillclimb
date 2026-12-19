//@ check-fail
//@ diagnostic-span: 37..57
use jillclimb_bytecode::{Program, Target};
use jillclimb_handler::FrameSite;
pub fn find(program: &Program<&[u8]>) {
    let _ = FrameSite::new(program, Target(1)..Target(7), Target(4));
    //~^ ERROR E0308
}
