//! External clients of the verified program and its instruction records.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::{check, check_pair};

const JUMP: &str = "use jillclimb_bytecode::{Builder, CodeHost, Forward, Instruction, Register};
pub fn jump<H: CodeHost>(builder: &mut Builder<H>) {
    builder.writer(|mut writer| {
        let ret = Instruction::Return { src: Register(0) };
        let Ok(site) = writer.forward(Forward::Jump) else { return };
        let Ok(end) = writer.emit(ret) else { return };
        let _ = writer.patch(site, end);
    });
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
    check(
        "use jillclimb_bytecode::{Builder, CodeHost, Forward};
        pub fn swap<H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>, c: &mut Builder<H>) {
            a.writer(|mut w| {
                let Ok(patch) = w.forward(Forward::Jump) else { return };
                core::mem::swap(b, c);
                let _ = w.patch(patch, w.current());
            });
        }",
        "swap(b, c)",
        "swap(w.builder, c)",
        "E0616",
    );
}

/// A nested writer with the same host and instruction may only resolve
/// its own patch. The enclosing callback can return an unrelated borrow.
#[test]
fn nested_writers_have_distinct_identities() {
    check_pair(
        "use jillclimb_bytecode::{Builder, CodeHost, Forward};
        pub fn open<'a, H: CodeHost>(a: &mut Builder<H>, b: &mut Builder<H>, text: &'a str) -> &'a str {
            a.writer(|mut first| {
                b.writer(|mut second| {
                    let end = second.current();
                    if let Ok(p) = first.forward(Forward::Jump) { let _ = first.patch(p, end); }
                });
                text
            })
        }",
        "first.forward(Forward::Jump) { let _ = first.patch",
        "first.forward(Forward::Jump) { let _ = second.patch",
        "E0521",
    );
}

/// Only an ordinary address can leave a scope. A patch cannot survive
/// into a sibling session, even with the same builder.
#[test]
fn sibling_sessions_cannot_share_a_patch() {
    check(
        "use jillclimb_bytecode::{Builder, CodeHost, Forward};
        pub fn open<H: CodeHost>(builder: &mut Builder<H>) {
            let mut saved = None;
            builder.writer(|mut w| {
                if let Ok(patch) = w.forward(Forward::Jump) {
                    saved = Some(patch.target());
                }
            });
            builder.writer(|_| { let _ = saved.take(); });
        }",
        "saved = Some(patch.target());",
        "saved = Some(patch);",
        "E0521",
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

/// A local ordinal cannot authorize an epoch, and clients cannot copy
/// declaration evidence into another epoch through its private field.
#[test]
fn retained_epoch_requires_a_qualified_writer() {
    check(
        "use jillclimb_code_history::{BYTECODE_VERSION, ImageEpoch};
        pub fn read() {
            let _ = ImageEpoch::retained(BYTECODE_VERSION, None);
        }",
        "None",
        "Some(362_u16)",
        "E0308",
    );
    check(
        "use jillclimb_code_history::{CodeRecord, ImageEpoch};
        pub fn inspect(epoch: ImageEpoch) {
            let _ = epoch.admit(CodeRecord::Goal, 2);
        }",
        "epoch.admit(CodeRecord::Goal, 2)",
        "epoch.0",
        "E0616",
    );
}
