//@ check-fail
//@ diagnostic-span: 21..35
pub fn read(program: &mut jillclimb_bytecode::Program<Vec<u8>>) {
    let _ = program.buffer.clear();
    //~^ ERROR E0616
}
