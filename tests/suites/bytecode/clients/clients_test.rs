//! External clients of the verified program and its instruction records.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

const JUMP: &str =
    "use jillclimb_bytecode::{Builder, CodeHost, Forward, Instruction, PatchOwner, Register};
pub fn jump<H: CodeHost>(builder: &mut Builder<H>) {
    let mut owner = PatchOwner::default();
    let mut writer = builder.writer(&mut owner);
    let ret = Instruction::Return { src: Register(0) };
    let Ok(site) = writer.forward(Forward::Jump) else { return };
    let Ok(end) = writer.emit(ret) else { return };
    let _ = writer.patch(site, end);
}";

/// A constant index cannot address an instruction.
#[test]
fn jump_requires_target() {
    check(
        "pub fn jump() -> jillclimb_bytecode::Instruction {
            jillclimb_bytecode::Instruction::Jump { target: jillclimb_bytecode::Target(0) }
        }",
        "jillclimb_bytecode::Target(0)",
        "jillclimb_bytecode::ConstantId(0)",
        "E0308",
    );
}

/// Only a register can receive the value loaded from a constant.
#[test]
fn load_requires_register() {
    check(
        "pub fn load() -> jillclimb_bytecode::Instruction {
            jillclimb_bytecode::Instruction::LoadConstant {
                dst: jillclimb_bytecode::Register(0),
                constant: jillclimb_bytecode::ConstantId(0),
            }
        }",
        "jillclimb_bytecode::Register(0)",
        "jillclimb_bytecode::Target(0)",
        "E0308",
    );
}

/// Even an exclusive reference to a program cannot mutate verified bytes.
#[test]
fn packed_bytes_are_private() {
    check(
        "pub fn read(program: &mut jillclimb_bytecode::Program<Vec<u8>>) {
            let _ = program.instruction(jillclimb_bytecode::Target(0));
        }",
        "instruction(jillclimb_bytecode::Target(0))",
        "buffer.clear()",
        "E0616",
    );
}

/// A verified borrow cannot outlive the backing storage.
#[test]
fn verified_borrow_cannot_escape() {
    check(
        "use jillclimb_bytecode::Program;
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
        "use jillclimb_bytecode::{Builder, CodeHost, Program};
        pub fn run<H: CodeHost>(program: Program<H::BytecodeBuffer>, _builder: Builder<H>) {
            let _: Program<H::BytecodeBuffer> = program;
        }",
        "= program;",
        "= _builder;",
        "E0308",
    );
}

/// An ordinary instruction cannot issue a patch.
#[test]
fn return_cannot_issue_patch() {
    check(JUMP, "Forward::Jump", "ret", "E0308");
}

/// Knowing the exact pending address conveys no permission to write there.
#[test]
fn address_cannot_resolve_patch() {
    check(JUMP, "site, end", "site.target(), end", "E0308");
}

/// Resolving a patch consumes its handle even when the write fails.
#[test]
fn patch_is_single_use() {
    check(
        JUMP,
        "writer.patch(site, end);",
        "writer.patch(site, end); let _ = writer.patch(site, end);",
        "E0382",
    );
    check(JUMP, "site, end", "site.clone(), end", "E0599");
}

/// A writer cannot give out mutable builder access that would permit swapping
/// another program into the session while a patch is live.
#[test]
fn writer_keeps_exclusive_builder() {
    check(
        JUMP,
        "let Ok(end)",
        "let _: &mut Builder<H> = &mut writer; let Ok(end)",
        "E0308",
    );
}

/// Even after dropping a writer, its identity cannot be lent to another
/// builder while a patch from the old session remains usable.
#[test]
fn live_patch_prevents_recycling_owner() {
    check(
        "use jillclimb_bytecode::{Builder, CodeHost, Forward, PatchOwner};
        pub fn open<H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>) {
            let mut first = PatchOwner::default();
            let mut second = PatchOwner::default();
            let mut writer = a.writer(&mut first);
            let Ok(site) = writer.forward(Forward::Jump) else { return };
            drop(writer);
            let _ = b.writer(&mut second);
            let _ = site.target();
        }",
        "&mut second",
        "&mut first",
        "E0499",
    );
}

/// The builder has no second write path that bypasses the session and handle.
#[test]
fn builder_cannot_patch_raw_address() {
    check(
        JUMP,
        "writer.patch(site, end);",
        "writer.patch(site, end); let _ = builder.patch(end, end);",
        "E0599",
    );
}
