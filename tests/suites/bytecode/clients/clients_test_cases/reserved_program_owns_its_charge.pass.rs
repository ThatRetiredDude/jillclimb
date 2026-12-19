//@ check-pass
use jillclimb_bytecode::{Program, ReservedProgram};
pub fn publish(restored: ReservedProgram<'_, Vec<u8>>) -> Program<Vec<u8>> {
    restored.keep()
}
