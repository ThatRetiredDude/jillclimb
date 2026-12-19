//@ check-fail
//@ diagnostic-span: 39..50
use jillclimb_bytecode::{Builder, CodeHost, Program};
pub fn run<H: CodeHost>(program: Program<H::BytecodeBuffer>, _builder: Builder<H>) {
    let _: Program<H::BytecodeBuffer> = _builder;
    //~^ ERROR E0308
}
