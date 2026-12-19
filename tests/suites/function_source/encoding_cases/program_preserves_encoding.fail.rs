//@ check-fail
//@ diagnostic-span: 13..43
pub fn render(program: &jillclimb_bytecode::Program<&[u8]>) {
    let _ = program.encoded_source_bytes();
    //~^ ERROR E0599
}
