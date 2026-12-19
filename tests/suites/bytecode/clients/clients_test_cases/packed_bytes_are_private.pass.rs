//@ check-pass
pub fn read(program: &mut jillclimb_bytecode::Program<Vec<u8>>) {
    let _ = program.instruction(jillclimb_bytecode::Target(0));
}
