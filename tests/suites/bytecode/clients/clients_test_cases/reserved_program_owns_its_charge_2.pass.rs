//@ check-pass
pub fn read(restored: jillclimb_bytecode::ReservedProgram<'_, Vec<u8>>) -> usize {
    let code = restored.program();
    code.byte_len()
}
