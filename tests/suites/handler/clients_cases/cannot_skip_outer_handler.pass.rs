//@ check-pass
use jillclimb_bytecode::{Program, Target};
use jillclimb_handler::FrameSite;
pub fn find(program: &Program<&[u8]>) {
    let _ = FrameSite::new(program, None, Target(4));
}
