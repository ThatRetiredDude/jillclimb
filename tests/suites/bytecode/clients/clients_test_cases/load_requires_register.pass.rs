//@ check-pass
pub fn load() -> jillclimb_bytecode::Instruction {
    jillclimb_bytecode::Instruction::LoadConstant {
        dst: jillclimb_bytecode::Register(0),
        constant: jillclimb_bytecode::ConstantId(0),
    }
}
