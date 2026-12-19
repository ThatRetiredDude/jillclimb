//@ check-fail
//@ diagnostic-span: 53..86
pub fn jump() -> jillclimb_bytecode::Instruction {
    jillclimb_bytecode::Instruction::Jump { target: jillclimb_bytecode::ConstantId(0) }
    //~^ ERROR E0308
}
