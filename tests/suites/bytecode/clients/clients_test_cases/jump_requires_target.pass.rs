//@ check-pass
pub fn jump() -> jillclimb_bytecode::Instruction {
    jillclimb_bytecode::Instruction::Jump { target: jillclimb_bytecode::Target(0) }
}
