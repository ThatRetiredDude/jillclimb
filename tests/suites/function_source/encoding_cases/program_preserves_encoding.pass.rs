//@ check-pass
pub fn render(program: &jillclimb_bytecode::Program<&[u8]>) {
    let _ = program.source_span(0..program.source_len());
}
