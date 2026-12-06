//! External clients of the verified program and its instruction records.
#![forbid(unsafe_code)]
#![cfg(test)]

use compile_fail::check;

/// A constant index cannot address an instruction.
#[test]
fn jump_requires_target() {
    check(
        "pub fn jump() -> bytecode::Instruction {
            bytecode::Instruction::Jump { target: bytecode::Target(0) }
        }",
        "bytecode::Target(0)",
        "bytecode::ConstantId(0)",
        "E0308",
    );
}

/// Only a register can receive the value loaded from a constant.
#[test]
fn load_requires_register() {
    check(
        "pub fn load() -> bytecode::Instruction {
            bytecode::Instruction::LoadConstant {
                dst: bytecode::Register(0),
                constant: bytecode::ConstantId(0),
            }
        }",
        "bytecode::Register(0)",
        "bytecode::Target(0)",
        "E0308",
    );
}

/// Even an exclusive reference to a program cannot mutate verified bytes.
#[test]
fn packed_bytes_are_private() {
    check(
        "pub fn read(program: &mut bytecode::Program<Vec<u8>>) {
            let _ = program.instruction(bytecode::Target(0));
        }",
        "instruction(bytecode::Target(0))",
        "buffer.clear()",
        "E0616",
    );
}

/// A verified borrow cannot outlive the backing storage.
#[test]
fn verified_borrow_cannot_escape() {
    check(
        "use bytecode::Program;
        pub fn borrow(original: &Program<Vec<u8>>, _local: Program<Vec<u8>>) -> Option<Program<&[u8]>> {
            original.borrowed()
        }",
        "original.borrowed()",
        "_local.borrowed()",
        "E0515",
    );
}

/// An unfinished builder cannot be supplied as a verified program.
#[test]
fn builder_is_not_executable() {
    check(
        "use bytecode::{Builder, CodeHost, Program};
        pub fn run<H: CodeHost>(program: Program<H::BytecodeBuffer>, _builder: Builder<H>) {
            let _: Program<H::BytecodeBuffer> = program;
        }",
        "= program;",
        "= _builder;",
        "E0308",
    );
}
