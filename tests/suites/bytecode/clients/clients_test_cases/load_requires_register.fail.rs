//@ check-fail
//@ diagnostic-span: 14..43
pub fn load() -> jillclimb_bytecode::Instruction {
    jillclimb_bytecode::Instruction::LoadConstant {
        dst: jillclimb_bytecode::Target(0),
        //~^ ERROR E0308
        constant: jillclimb_bytecode::ConstantId(0),
    }
}
