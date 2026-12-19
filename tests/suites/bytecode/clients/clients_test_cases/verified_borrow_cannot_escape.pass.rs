//@ check-pass
use jillclimb_bytecode::Program;
pub fn borrow(original: &Program<Vec<u8>>, _local: Program<Vec<u8>>) -> Option<Program<&[u8]>> {
    original.borrowed()
}
