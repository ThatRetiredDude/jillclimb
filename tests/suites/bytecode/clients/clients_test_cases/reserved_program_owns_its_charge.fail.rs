//@ check-fail
//@ diagnostic-span: 5..18
use jillclimb_bytecode::{Program, ReservedProgram};
pub fn publish(restored: ReservedProgram<'_, Vec<u8>>) -> Program<Vec<u8>> {
    restored.code
    //~^ ERROR E0616
}
