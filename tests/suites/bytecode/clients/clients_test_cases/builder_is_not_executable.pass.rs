//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost, Program};
pub fn run<H: CodeHost>(program: Program<H::BytecodeBuffer>, _builder: Builder<H>) {
    let _: Program<H::BytecodeBuffer> = program;
}
