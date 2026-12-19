//@ check-fail
//@ diagnostic-span: 5..36
pub fn read(restored: jillclimb_bytecode::ReservedProgram<'_, Vec<u8>>) -> usize {
    let code = restored.program();
    drop(restored); code.byte_len()
    //~^ ERROR E0505
}
