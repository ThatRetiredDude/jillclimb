#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    AssemblyLayout, BinaryOp, Builder, BytecodeError, CompileOptions, Condition, Constant,
    ConstantId, Cursor, Declaration, Function, FunctionId, FunctionKind, ImageHost, ImportPhase,
    Instruction, Layout, Limbs, MethodKind, Register, Sections, Target, Text, UnaryOp,
    VerificationHost,
};
use jillclimb_bytecode::{Forward, Goal, ModuleEntry, ModuleEntryId, Program, SourceEncoding};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_records::{Encoding, INSTRUCTION_BYTES};

struct Storage;

impl Host for Storage {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_bytecode::PatternHost for Storage {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(rows)
    }
}

impl ImageHost for Storage {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Self::Error> {
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(bytes)?;
        buffer.resize(bytes, 0xff);
        Ok(buffer)
    }
}

impl VerificationHost for Storage {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(rows)
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("test storage must complete immediately"),
    }
}

fn module(
    entries: &[ModuleEntry],
    goal: Goal,
    budget: &mut Budget,
) -> Result<Program<Vec<u8>>, Fault<TryReserveError>> {
    let options = CompileOptions {
        goal,
        strict: false,
    };
    let layout = Layout {
        registers: 1,
        constants: 5,
        instructions: 2,
    };
    let sections = Sections {
        text_units: 4,
        functions: 1,
        module_entries: u32::try_from(entries.len()).unwrap(),
    };
    let (mut builder, mut memory) = ready(Builder::with_sections(
        &Storage,
        budget,
        include_str!("bytecode_cases/module_source.raw.js"),
        options,
        layout,
        sections,
    ))?;
    for (start, unit) in (0..).zip([120, 121, 120, 0xd800]) {
        builder.unit(unit).unwrap();
        builder
            .constant(Constant::String(Text { start, len: 1 }))
            .unwrap();
    }
    builder.constant(Constant::Undefined).unwrap();
    builder
        .function(Function {
            kind: FunctionKind::Normal,
            strict: true,
            entry: Target(1),
            registers: 1,
            length: 0,
            name: Some(ConstantId(0)),
            source_start: 0,
            source_end: 0,
        })
        .unwrap();
    for &entry in entries {
        builder.module_entry(entry).unwrap();
    }
    assert!(matches!(
        builder.module_entry(ModuleEntry::ExportStar),
        Err(Fault::Bytecode(BytecodeError::Layout))
    ));
    for _ in 0..2 {
        builder
            .emit(Instruction::Return { src: Register(0) })
            .unwrap();
    }
    ready(builder.finish(&Storage, &mut memory))
}

/// A verified eval image still needs the caller's lexical environment.
/// Reject it before committing its storage, then retry on the same meter.
#[test]
fn top_level_publication() {
    let mut budget = Budget::new(&Policy::default());
    for goal in [Goal::Eval, Goal::Script] {
        let layout = Layout {
            registers: 1,
            constants: 0,
            instructions: 1,
        };
        let assembly = ready(Builder::assemble(
            &Storage,
            AssemblyLayout::current(&mut budget, layout),
            "",
            CompileOptions {
                goal,
                strict: false,
            },
            Sections::default(),
            async |_, builder| {
                builder
                    .emit(Instruction::Return { src: Register(0) })
                    .map(|_| ())
            },
        ))
        .unwrap();
        let result = assembly.finish_top_level();
        if goal == Goal::Eval {
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        } else {
            let root = result.unwrap();
            assert_eq!(
                root.options().goal,
                jillclimb_bytecode::TopLevelGoal::Script
            );
            assert_eq!(budget.used(Resource::MemoryBytes), root.byte_len());
        }
    }
}

/// Forward local references, re-exported imports, function bindings and
/// request attributes survive encoding and have no host identity.
#[test]
fn module_rows() {
    let x = ConstantId(0);
    let y = ConstantId(1);
    let request = ModuleEntry::Request {
        specifier: ConstantId(3),
    };
    let attribute = ModuleEntry::Attribute {
        key: ConstantId(3),
        value: x,
    };
    let var = ModuleEntry::Binding {
        name: x,
        kind: Declaration::Var,
    };
    let export = ModuleEntry::Export {
        local: x,
        exported: y,
    };
    for entries in [
        &[
            export,
            request,
            attribute,
            ModuleEntry::ImportNamespace { local: x },
        ][..],
        &[
            request,
            attribute,
            ModuleEntry::Import {
                local: x,
                imported: y,
            },
            export,
        ],
        &[
            request,
            ModuleEntry::ExportFrom {
                imported: y,
                exported: x,
            },
            request,
            ModuleEntry::ExportStar,
        ],
        &[
            request,
            attribute,
            ModuleEntry::ExportNamespace { exported: x },
            request,
            attribute,
        ],
        &[export, var, var],
        &[
            export,
            ModuleEntry::Function {
                name: x,
                function: FunctionId(0),
            },
        ],
    ] {
        let mut budget = Budget::new(&Policy::default());
        let program = module(entries, Goal::Module, &mut budget).unwrap();
        for (index, entry) in (0..).zip(entries) {
            assert_eq!(program.module_entry(ModuleEntryId(index)), Some(*entry));
        }
        assert!(
            program
                .module_entry(ModuleEntryId(program.sections().module_entries))
                .is_none()
        );
        assert_eq!(program.verify_work(), budget.used(Resource::VerifyWork));
        assert!(program.function(FunctionId(0)).is_some());
        assert!(program.instruction(Target(1)).is_some());
    }
}

/// A cache cannot smuggle bad operands, duplicate decoded names, dangling
/// locals, an orphaned request member or a static import into a script.
#[test]
fn reject_module_rows() {
    let x = ConstantId(0);
    let alias = ConstantId(2);
    let request = ModuleEntry::Request { specifier: x };
    let attribute = ModuleEntry::Attribute { key: x, value: x };
    let import = ModuleEntry::ImportNamespace { local: x };
    let export = ModuleEntry::Export {
        local: x,
        exported: x,
    };
    for entries in [
        &[attribute][..],
        &[import],
        &[export],
        &[ModuleEntry::ExportStar],
        &[request, import, attribute],
        &[request, import, ModuleEntry::ExportStar],
        &[
            request,
            attribute,
            ModuleEntry::Attribute {
                key: alias,
                value: x,
            },
        ],
        &[
            request,
            import,
            export,
            ModuleEntry::Export {
                local: x,
                exported: alias,
            },
        ],
        &[
            request,
            import,
            ModuleEntry::Binding {
                name: alias,
                kind: Declaration::Let,
            },
        ],
        &[ModuleEntry::Function {
            name: x,
            function: FunctionId(1),
        }],
        &[ModuleEntry::Binding {
            name: x,
            kind: Declaration::FunctionName,
        }],
        &[ModuleEntry::Request {
            specifier: ConstantId(4),
        }],
        &[ModuleEntry::Request {
            specifier: ConstantId(u32::MAX),
        }],
        &[
            request,
            ModuleEntry::Import {
                imported: ConstantId(3),
                local: x,
            },
        ],
        &[
            request,
            ModuleEntry::ExportNamespace {
                exported: ConstantId(3),
            },
        ],
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        assert!(
            matches!(
                module(entries, Goal::Module, &mut budget),
                Err(Fault::Bytecode(BytecodeError::Module))
            ),
            "{entries:?}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    let mut budget = Budget::new(&Policy::permissive());
    assert!(matches!(
        module(&[request], Goal::Script, &mut budget),
        Err(Fault::Bytecode(BytecodeError::Layout))
    ));
}

/// Module images must reject the guest script encoding before requesting
/// storage. A literal private-use character in UTF-8 remains valid.
#[test]
fn module_source_encoding_precedes_storage() {
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 1,
    };
    for goal in [Goal::Script, Goal::Module] {
        for encoding in [SourceEncoding::Utf8, SourceEncoding::Surrogates] {
            let mut budget = Budget::new(&policy);
            let error = ready(Builder::with_sections(
                &Storage,
                &mut budget,
                encoding.text("/*\u{f0000}*/"),
                CompileOptions { goal, strict: true },
                layout,
                Sections::default(),
            ))
            .err()
            .expect("a zero memory budget cannot admit the image");
            if goal == Goal::Module && encoding == SourceEncoding::Surrogates {
                assert!(matches!(error, Fault::Bytecode(BytecodeError::Layout)));
            } else {
                assert!(matches!(error, Fault::Exhausted(Resource::MemoryBytes)));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Dynamic verification work remains part of the sealed program's admission
/// cost, including comparison of two different constants with equal content.
#[test]
fn module_verification_budget() {
    let entries = [
        ModuleEntry::Export {
            local: ConstantId(2),
            exported: ConstantId(0),
        },
        ModuleEntry::Binding {
            name: ConstantId(0),
            kind: Declaration::Const,
        },
    ];
    let mut policy = Policy::permissive();
    let program = module(&entries, Goal::Module, &mut Budget::new(&policy)).unwrap();
    let work = program.verify_work();
    for limit in [0, work - 1, work] {
        policy.set(Resource::VerifyWork, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        assert_eq!(program.admit(&Storage, &mut budget).is_ok(), limit == work);
        let result = module(&entries, Goal::Module, &mut budget);
        if limit == work {
            assert!(result.is_ok());
        } else {
            assert!(matches!(
                result,
                Err(Fault::Exhausted(Resource::VerifyWork))
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Emission owns its source and preserves operands and negative zero exactly.
#[test]
fn round_trip() {
    let source = String::from(include_str!("bytecode_cases/round_trip_source.raw.js"));
    let mut budget = Budget::new(&Policy::default());
    let layout = Layout {
        registers: 2,
        constants: 2,
        instructions: 5,
    };
    let (mut builder, mut memory) = ready(Builder::new(
        &Storage,
        &mut budget,
        &source,
        CompileOptions::default(),
        layout,
    ))
    .unwrap();
    drop(source);
    let first = Register(0);
    let second = Register(1);
    let instructions = [
        Instruction::LoadConstant {
            dst: first,
            constant: builder.constant(Constant::Number(-0.0)).unwrap(),
        },
        Instruction::LoadConstant {
            dst: second,
            constant: builder.constant(Constant::Null).unwrap(),
        },
        Instruction::Binary {
            dst: first,
            op: BinaryOp::Add,
            left: first,
            right: second,
        },
        Instruction::Unary {
            dst: first,
            op: UnaryOp::Void,
            src: first,
        },
        Instruction::Return { src: first },
    ];
    for instruction in instructions {
        builder.emit(instruction).unwrap();
    }
    assert!(matches!(
        builder.constant(Constant::Undefined),
        Err(Fault::Bytecode(BytecodeError::Layout))
    ));
    assert!(matches!(
        builder.emit(Instruction::Return { src: first }),
        Err(Fault::Bytecode(BytecodeError::Layout))
    ));
    let program = ready(builder.finish(&Storage, &mut memory)).unwrap();
    memory.keep();
    assert_eq!(program.layout(), layout);
    assert_eq!(program.source(), Some("void(-0 + null)"));
    assert_eq!(budget.used(Resource::MemoryBytes), program.byte_len());
    let Some(Constant::Number(n)) = program.constant(ConstantId(0)) else {
        panic!("missing number");
    };
    assert_eq!(n.to_bits(), (-0.0_f64).to_bits());
    assert_eq!(program.constant(ConstantId(1)), Some(Constant::Null));
    for (index, instruction) in (0..).zip(instructions) {
        assert_eq!(program.instruction(Target(index)), Some(instruction));
    }
    assert!(program.instruction(Target(5)).is_none());
    assert!(program.constant(ConstantId(2)).is_none());
}

/// A forward branch can be patched, but one past the last instruction is invalid.
#[test]
fn branch_targets() {
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 2,
    };
    let test = Register(0);
    let when = Condition::NotNullish;
    for target in [Target(1), Target(2)] {
        let mut budget = Budget::new(&Policy::default());
        let (mut builder, mut memory) = ready(Builder::new(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        let (from, end, result) = builder.writer(|mut writer| {
            let pending = writer.forward(Forward::Branch { test, when }).unwrap();
            let from = pending.target();
            let end = writer.emit(Instruction::Throw { src: test }).unwrap();
            (from, end, writer.patch(pending, target))
        });
        if target == end {
            result.unwrap();
            let code = ready(builder.finish(&Storage, &mut memory)).unwrap();
            assert_eq!(
                code.instruction(from),
                Some(Instruction::Branch { test, when, target })
            );
        } else {
            assert!(matches!(
                result,
                Err(Fault::Bytecode(BytecodeError::ControlFlow))
            ));
            assert!(matches!(
                ready(builder.finish(&Storage, &mut memory)),
                Err(Fault::Bytecode(BytecodeError::Incomplete))
            ));
        }
    }
}

/// Only the completed writer can publish, even if a nested writer resolves
/// an instruction identical to the abandoned one at the same address.
#[test]
fn abandoned_patch() {
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 1,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let mut first = Budget::new(&policy);
        let mut second = Budget::new(&policy);
        let options = CompileOptions::default();
        let (mut a, mut left) =
            ready(Builder::new(&Storage, &mut first, "", options, layout)).unwrap();
        let (mut b, mut right) =
            ready(Builder::new(&Storage, &mut second, "", options, layout)).unwrap();
        a.writer(|mut outer| {
            let abandoned = outer.forward(Forward::Jump).unwrap();
            b.writer(|mut inner| {
                let own = inner.forward(Forward::Jump).unwrap();
                assert_eq!(own.target(), abandoned.target());
                inner.patch(own, Target(0)).unwrap();
            });
        });
        assert!(matches!(
            ready(a.finish(&Storage, &mut left)),
            Err(Fault::Bytecode(BytecodeError::Incomplete))
        ));
        let code = ready(b.finish(&Storage, &mut right)).unwrap();
        assert_eq!(
            code.instruction(Target(0)),
            Some(Instruction::Jump { target: Target(0) })
        );
        drop(left);
        assert_eq!(first.used(Resource::MemoryBytes), 0);
    }
}

/// Live handles survive further emissions. Either resolution order preserves
/// the two instructions and their distinct destinations.
#[test]
fn multiple_forward_patches() {
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 3,
    };
    let test = Register(0);
    let when = Condition::NotNullish;
    for policy in [Policy::default(), Policy::permissive()] {
        for reverse in [false, true] {
            let mut budget = Budget::new(&policy);
            let (mut builder, mut guard) = ready(Builder::new(
                &Storage,
                &mut budget,
                "",
                CompileOptions::default(),
                layout,
            ))
            .unwrap();
            builder
                .writer(|mut writer| {
                    let first = writer.forward(Forward::Jump)?;
                    let second = writer.forward(Forward::Branch { test, when })?;
                    let next = second.target();
                    let end = writer.emit(Instruction::Return { src: test })?;
                    if reverse {
                        writer.patch(second, end)?;
                        writer.patch(first, next)
                    } else {
                        writer.patch(first, next)?;
                        writer.patch(second, end)
                    }
                })
                .unwrap();
            let program = ready(builder.finish(&Storage, &mut guard)).unwrap();
            assert_eq!(
                program.instruction(Target(0)),
                Some(Instruction::Jump { target: Target(1) })
            );
            assert_eq!(
                program.instruction(Target(1)),
                Some(Instruction::Branch {
                    test,
                    when,
                    target: Target(2)
                })
            );
            assert_eq!(
                program.instruction(Target(2)),
                Some(Instruction::Return { src: test })
            );
        }
    }
}

/// Source identity and decoded UTF-16 are distinct. Lone surrogates in
/// constants must survive without conversion through a Rust string.
#[test]
fn text_pool() {
    let source = include_str!("bytecode_cases/text_pool_source.raw.js");
    let mut budget = Budget::new(&Policy::default());
    let layout = Layout {
        registers: 1,
        constants: 2,
        instructions: 5,
    };
    let (mut code, mut guard) = ready(Builder::with_text(
        &Storage,
        &mut budget,
        source,
        CompileOptions::default(),
        layout,
        2,
    ))
    .unwrap();
    code.unit(97).unwrap();
    code.unit(0xd812).unwrap();
    assert!(matches!(
        code.unit(0),
        Err(Fault::Bytecode(BytecodeError::Layout))
    ));
    let name = code
        .constant(Constant::String(Text { start: 0, len: 1 }))
        .unwrap();
    let literal = Text { start: 1, len: 1 };
    let constant = code.constant(Constant::String(literal)).unwrap();
    let dst = Register(0);
    let instructions = [
        Instruction::Declare {
            name,
            kind: Declaration::Let,
        },
        Instruction::LoadConstant { dst, constant },
        Instruction::Initialize { name, src: dst },
        Instruction::LoadName {
            dst,
            name,
            strict: false,
        },
        Instruction::Return { src: dst },
    ];
    for instruction in instructions {
        code.emit(instruction).unwrap();
    }
    let program = ready(code.finish(&Storage, &mut guard)).unwrap();
    assert_eq!(program.source(), Some(source));
    assert_eq!(program.constant(constant), Some(Constant::String(literal)));
    assert!(program.text(literal).unwrap().eq([0xd812]));
    assert_eq!(program.text(Text { start: 2, len: 0 }).unwrap().len(), 0);
    assert!(
        program
            .text(Text {
                start: u32::MAX,
                len: 1
            })
            .is_none()
    );
    assert_eq!(
        Some(program.byte_len()),
        layout.byte_len(source.len(), program.sections())
    );
    for (index, instruction) in (0..).zip(instructions) {
        assert_eq!(program.instruction(Target(index)), Some(instruction));
    }
}

/// Names require valid string constants. Control flow cannot replay or
/// enter the middle of a scope's declaration prologue.
#[test]
fn invalid_declarations() {
    let valid = Constant::String(Text { start: 0, len: 0 });
    let invalid = Constant::String(Text { start: 0, len: 1 });
    let ret = Instruction::Return { src: Register(0) };
    let declare = Instruction::Declare {
        name: ConstantId(0),
        kind: Declaration::Var,
    };
    for (constant, instructions, cause) in [
        (Constant::Null, [declare, ret, ret], BytecodeError::Operand),
        (invalid, [ret, ret, ret], BytecodeError::Constant),
        (valid, [ret, declare, ret], BytecodeError::ControlFlow),
        (
            valid,
            [declare, declare, Instruction::Jump { target: Target(1) }],
            BytecodeError::ControlFlow,
        ),
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        let layout = Layout {
            registers: 1,
            constants: 1,
            instructions: 3,
        };
        let (mut code, mut guard) = ready(Builder::new(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        code.constant(constant).unwrap();
        for instruction in instructions {
            code.emit(instruction).unwrap();
        }
        assert_eq!(
            ready(code.finish(&Storage, &mut guard)).err(),
            Some(Fault::Bytecode(cause))
        );
    }
}

/// The entire call window is verified without overflowing, including the
/// receiver on an ordinary call and no receiver on construction.
#[test]
fn call_windows() {
    let layout = Layout {
        registers: 3,
        constants: 0,
        instructions: 2,
    };
    let dst = Register(0);
    let callee = Register(1);
    for (instruction, valid) in [
        (
            Instruction::CopyDataProperties {
                dst,
                src: callee,
                count: 1,
            },
            true,
        ),
        (
            Instruction::CopyDataProperties {
                dst,
                src: callee,
                count: u32::MAX,
            },
            false,
        ),
        (
            Instruction::CallEval {
                dst,
                callee,
                count: 0,
                strict: false,
            },
            true,
        ),
        (
            Instruction::CallEval {
                dst,
                callee,
                count: 1,
                strict: true,
            },
            false,
        ),
        (
            Instruction::Call {
                dst,
                callee,
                count: 0,
            },
            true,
        ),
        (
            Instruction::Call {
                dst,
                callee,
                count: 1,
            },
            false,
        ),
        (
            Instruction::Construct {
                dst,
                callee,
                count: 1,
            },
            true,
        ),
        (
            Instruction::Construct {
                dst,
                callee,
                count: u32::MAX,
            },
            false,
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::new(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        code.emit(instruction).unwrap();
        code.emit(Instruction::Return { src: dst }).unwrap();
        let result = ready(code.finish(&Storage, &mut guard));
        if valid {
            assert_eq!(result.unwrap().instruction(Target(0)), Some(instruction));
        } else {
            assert!(matches!(
                result,
                Err(Fault::Bytecode(BytecodeError::Operand))
            ));
        }
    }
}

/// A function can use more registers than its caller. Its code, targets and
/// UTF-8 source span must all stay within independently verified bounds.
#[test]
fn function_regions() {
    let source = include_str!("bytecode_cases/function_regions_source.raw.js");
    let options = CompileOptions::default();
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 4,
    };
    let sections = Sections {
        functions: 1,
        ..Sections::default()
    };
    let function = Function {
        kind: FunctionKind::Arrow,
        strict: false,
        entry: Target(2),
        registers: 2,
        length: 1,
        name: None,
        source_start: 0,
        source_end: 6,
    };
    let ret = Instruction::Return { src: Register(0) };
    let arg = Instruction::Argument {
        dst: Register(1),
        index: 0,
    };
    let jump = |index| Instruction::Jump {
        target: Target(index),
    };
    for (descriptor, exit, body, error) in [
        (function, ret, arg, None),
        (
            Function {
                kind: FunctionKind::DefaultBase,
                strict: true,
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (function, jump(2), arg, Some(BytecodeError::ControlFlow)),
        (function, ret, jump(1), Some(BytecodeError::ControlFlow)),
        (
            function,
            Instruction::NewObject { dst: Register(0) },
            arg,
            Some(BytecodeError::ControlFlow),
        ),
        (
            Function {
                entry: Target(0),
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (
            Function {
                entry: Target(4),
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (
            Function {
                source_start: 1,
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (
            Function {
                source_end: 7,
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (
            Function {
                name: Some(ConstantId(u32::MAX)),
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Function),
        ),
        (
            Function {
                registers: 1,
                ..function
            },
            ret,
            arg,
            Some(BytecodeError::Operand),
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_sections(
            &Storage,
            &mut budget,
            source,
            options,
            layout,
            sections,
        ))
        .unwrap();
        let id = code.function(descriptor).unwrap();
        code.emit(Instruction::Closure {
            dst: Register(0),
            function: id,
        })
        .unwrap();
        code.emit(exit).unwrap();
        code.emit(body).unwrap();
        code.emit(Instruction::Return { src: Register(1) }).unwrap();
        let result = ready(code.finish(&Storage, &mut guard));
        if let Some(cause) = error {
            let fault = result.err().unwrap();
            assert_eq!(fault, Fault::Bytecode(cause));
            assert_eq!(fault.to_string(), cause.to_string());
        } else {
            let program = result.unwrap();
            assert_eq!(id, FunctionId(0));
            assert_eq!(program.function(id), Some(function));
            assert_eq!(program.bounds(None), Some(Target(0)..Target(2)));
            assert_eq!(program.bounds(Some(id)), Some(Target(2)..Target(4)));
            assert_eq!(program.verify_work(), guard.used(Resource::VerifyWork));
        }
    }
}

/// Retaining a program rechecks each realm's policy, charges work and live
/// memory, and is independent of the lifetime of the original buffer.
#[test]
fn retain_verified_code() {
    let source = " ".repeat(2049);
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 1,
    };
    let mut compile = Budget::new(&Policy::default());
    let (mut code, mut guard) = ready(Builder::new(
        &Storage,
        &mut compile,
        &source,
        CompileOptions::default(),
        layout,
    ))
    .unwrap();
    let ret = Instruction::Return { src: Register(0) };
    code.emit(ret).unwrap();
    let original = ready(code.finish(&Storage, &mut guard)).unwrap();
    guard.keep();
    let bytes = original.byte_len();
    let mut exact = Policy::permissive();
    for (resource, minimum) in [
        (Resource::VerifyWork, original.verify_work()),
        (Resource::MemoryBytes, bytes),
        (Resource::Fuel, bytes),
    ] {
        let mut strict = Policy::permissive();
        strict.set(resource, Limit::Finite(minimum - 1));
        let mut realm = Budget::new(&strict);
        assert!(
            matches!(ready(original.duplicate(&Storage, &mut realm)), Err(Fault::Exhausted(limit)) if limit==resource)
        );
        assert_eq!(realm.used(Resource::MemoryBytes), 0);
        exact.set(resource, Limit::Finite(minimum));
    }
    let mut realm = Budget::new(&exact);
    let borrowed = original.borrowed().unwrap();
    let copy = ready(borrowed.duplicate(&Storage, &mut realm))
        .unwrap()
        .keep();
    drop(original);
    assert_eq!(realm.used(Resource::MemoryBytes), bytes);
    assert_eq!(realm.used(Resource::Fuel), bytes);
    assert_eq!(copy.source(), Some(source.as_str()));
    assert_eq!(copy.instruction(Target(0)), Some(ret));
}

/// The pool stores predecoded `BigInt` values even at odd unit offsets. A failed
/// write can be retried, and exported padding has no stale host data.
#[test]
fn bigint_pool() {
    let layout = Layout {
        registers: 1,
        constants: 1,
        instructions: 1,
    };
    for high in [u32::MAX, 0] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_text(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
            7,
        ))
        .unwrap();
        code.unit(0xdc00).unwrap();
        assert!(matches!(
            code.limbs(&Storage, &mut guard, 3, |out, _| {
                out.fill(0xff);
                Ok(4)
            }),
            Err(Fault::Bytecode(BytecodeError::Constant))
        ));
        let limbs = code
            .limbs(&Storage, &mut guard, 3, |out, _| {
                assert_eq!(out, [0; 12]);
                out[4..8].copy_from_slice(&high.to_le_bytes());
                Ok(2)
            })
            .unwrap();
        assert_eq!(limbs, Limbs { start: 1, len: 2 });
        let constant = code.constant(Constant::BigInt(limbs)).unwrap();
        code.emit(Instruction::Return { src: Register(0) }).unwrap();
        let result = ready(code.finish(&Storage, &mut guard));
        if high == 0 {
            assert!(matches!(
                result,
                Err(Fault::Bytecode(BytecodeError::Constant))
            ));
        } else {
            let program = result.unwrap();
            assert_eq!(program.constant(constant), Some(Constant::BigInt(limbs)));
            assert_eq!(
                program.limbs(limbs).unwrap(),
                [0, high].map(u32::to_le_bytes)
            );
            assert!(program.text(Text { start: 5, len: 2 }).unwrap().eq([0, 0]));
            assert!(
                program
                    .limbs(Limbs {
                        start: 0,
                        len: u32::MAX
                    })
                    .is_none()
            );
        }
    }
}

/// Method installation cannot attach a home object to a constructor,
/// install an async getter, or weaken a class method's strictness.
#[test]
fn method_kinds() {
    let options = CompileOptions::default();
    let sections = Sections {
        functions: 1,
        ..Sections::default()
    };
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 4,
    };
    for (body, kind, strict, valid) in [
        (FunctionKind::Normal, MethodKind::ObjectMethod, false, false),
        (
            FunctionKind::AsyncMethod,
            MethodKind::ObjectGetter,
            true,
            false,
        ),
        (FunctionKind::Method, MethodKind::ClassGetter, false, false),
        (FunctionKind::Method, MethodKind::ClassGetter, true, true),
        (
            FunctionKind::GeneratorMethod,
            MethodKind::ObjectMethod,
            false,
            true,
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_sections(
            &Storage,
            &mut budget,
            "",
            options,
            layout,
            sections,
        ))
        .unwrap();
        let function = code
            .function(Function {
                entry: Target(2),
                registers: 1,
                kind: body,
                strict,
                length: 0,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
        let src = Register(0);
        let instruction = Instruction::DefineMethod {
            object: src,
            key: src,
            function,
            kind,
        };
        code.emit(instruction).unwrap();
        code.emit(Instruction::Return { src }).unwrap();
        if body.is_generator() {
            code.emit(Instruction::GeneratorStart).unwrap();
        } else {
            code.emit(Instruction::This { dst: src }).unwrap();
        }
        code.emit(Instruction::Return { src }).unwrap();
        let program = ready(code.finish(&Storage, &mut guard));
        if valid {
            assert_eq!(program.unwrap().instruction(Target(0)), Some(instruction));
        } else {
            assert!(matches!(
                program,
                Err(Fault::Bytecode(BytecodeError::Operand))
            ));
        }
    }
}

/// Mapped arguments use only a checked prefix of formal declarations in
/// a non-strict ordinary function. Claimed arity never drives verification.
#[test]
fn arguments_prologue() {
    let dst = Register(0);
    let ret = Instruction::Return { src: dst };
    let normal = FunctionKind::Normal;
    let options = CompileOptions::default();
    let layout = Layout {
        registers: 1,
        constants: 1,
        instructions: 4,
    };
    let sections = Sections {
        functions: 1,
        text_units: 1,
        ..Sections::default()
    };
    for (kind, strict, mapped, length, valid) in [
        (normal, false, true, 1, true),
        (normal, true, true, 1, false),
        (normal, true, false, 1, true),
        (normal, false, true, u32::MAX, false),
        (FunctionKind::Arrow, false, false, 0, false),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_sections(
            &Storage,
            &mut budget,
            "",
            options,
            layout,
            sections,
        ))
        .unwrap();
        code.unit(97).unwrap();
        let name = code
            .constant(Constant::String(Text { start: 0, len: 1 }))
            .unwrap();
        code.function(Function {
            entry: Target(1),
            registers: 1,
            kind,
            strict,
            length,
            name: None,
            source_start: 0,
            source_end: 0,
        })
        .unwrap();
        code.emit(ret).unwrap();
        code.emit(Instruction::Declare {
            name,
            kind: Declaration::Var,
        })
        .unwrap();
        let arguments = Instruction::Arguments { dst, mapped };
        code.emit(arguments).unwrap();
        code.emit(ret).unwrap();
        let result = ready(code.finish(&Storage, &mut guard));
        if valid {
            assert_eq!(result.unwrap().instruction(Target(2)), Some(arguments));
        } else {
            assert!(matches!(
                result,
                Err(Fault::Bytecode(BytecodeError::Operand))
            ));
        }
    }
}

/// Control flow cannot skip generator creation or replay it on resume.
#[test]
fn generator_phases() {
    let dst = Register(0);
    let ret = Instruction::Return { src: dst };
    let start = Instruction::GeneratorStart;
    let suspend = Instruction::Yield {
        dst,
        src: dst,
        returned: Target(4),
    };
    let result = Instruction::YieldResult {
        dst,
        src: dst,
        returned: Target(u32::MAX),
    };
    let key = Instruction::AsyncIteratorKey { dst };
    let adapt = Instruction::AsyncFromSync {
        dst,
        iterator: dst,
        next: dst,
    };
    let wait = Instruction::Await { dst, src: dst };
    let jump = |pc| Instruction::Jump { target: Target(pc) };
    let generator = FunctionKind::Generator;
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 5,
    };
    let sections = Sections {
        functions: 1,
        ..Sections::default()
    };
    for (kind, body, valid) in [
        (generator, [jump(2), start, result], true),
        (FunctionKind::Normal, [ret, result, ret], false),
        (generator, [jump(2), start, suspend], true),
        (generator, [jump(3), start, suspend], false),
        (generator, [jump(2), start, jump(2)], false),
        (generator, [ret, start, suspend], false),
        (generator, [suspend, start, ret], false),
        (generator, [start, start, suspend], false),
        (generator, [jump(2), ret, ret], false),
        (generator, [jump(2), start, wait], false),
        (FunctionKind::AsyncGenerator, [jump(2), start, wait], true),
        (FunctionKind::Normal, [jump(2), start, suspend], false),
        (FunctionKind::AsyncGenerator, [start, key, adapt], true),
        (FunctionKind::AsyncGenerator, [key, start, adapt], false),
        (FunctionKind::Normal, [key, adapt, ret], false),
        (FunctionKind::Async, [key, adapt, ret], true),
        (FunctionKind::Async, [jump(2), wait, ret], true),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_sections(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
            sections,
        ))
        .unwrap();
        code.function(Function {
            entry: Target(1),
            registers: 1,
            kind,
            strict: false,
            length: 0,
            name: None,
            source_start: 0,
            source_end: 0,
        })
        .unwrap();
        code.emit(ret).unwrap();
        for op in body {
            if let Instruction::YieldResult { dst, src, .. } = op {
                code.writer(|mut writer| {
                    let pending = writer.forward(Forward::YieldResult { dst, src })?;
                    writer.patch(pending, Target(4))
                })
                .unwrap();
            } else {
                code.emit(op).unwrap();
            }
        }
        code.emit(ret).unwrap();
        assert_eq!(
            ready(code.finish(&Storage, &mut guard)).is_ok(),
            valid,
            "{kind:?} {body:?}"
        );
    }
}

/// Tagged templates need a nonempty checked list of cooked/raw pairs.
/// Invalid escapes are permitted only in the cooked position.
#[test]
fn template_pairs() {
    let dst = Register(0);
    let layout = Layout {
        registers: 1,
        constants: 2,
        instructions: 2,
    };
    let text = Constant::String(Text { start: 0, len: 0 });
    for (cooked, raw, count, valid) in [
        (text, text, 1, true),
        (Constant::Undefined, text, 1, true),
        (text, Constant::Undefined, 1, false),
        (Constant::Null, text, 1, false),
        (text, text, 0, false),
        (text, text, u32::MAX, false),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::new(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        let first = code.constant(cooked).unwrap();
        code.constant(raw).unwrap();
        code.emit(Instruction::Template { dst, first, count })
            .unwrap();
        code.emit(Instruction::Return { src: dst }).unwrap();
        let result = ready(code.finish(&Storage, &mut guard));
        assert_eq!(result.is_ok(), valid);
        if let Ok(program) = result {
            assert_eq!(program.verify_work(), 7);
        }
    }
}

fn verify_regions(
    options: CompileOptions,
    script: &[Instruction],
    function: &[Instruction],
) -> Result<Program<Vec<u8>>, Fault<TryReserveError>> {
    verify_kind(options, script, FunctionKind::Normal, function)
}

fn verify_kind(
    options: CompileOptions,
    script: &[Instruction],
    kind: FunctionKind,
    function: &[Instruction],
) -> Result<Program<Vec<u8>>, Fault<TryReserveError>> {
    let layout = Layout {
        registers: 4,
        constants: 1,
        instructions: u32::try_from(script.len() + function.len()).unwrap(),
    };
    let sections = Sections {
        functions: u32::from(!function.is_empty()),
        ..Sections::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let (mut code, mut guard) = ready(Builder::with_sections(
        &Storage,
        &mut budget,
        "",
        options,
        layout,
        sections,
    ))?;
    code.constant(Constant::String(Text { start: 0, len: 0 }))
        .unwrap();
    if !function.is_empty() {
        code.function(Function {
            kind,
            strict: options.strict
                || options.goal == Goal::Module
                || matches!(kind, FunctionKind::Class | FunctionKind::Initializer),
            entry: Target(u32::try_from(script.len()).unwrap()),
            registers: 4,
            length: 0,
            name: None,
            source_start: 0,
            source_end: 0,
        })
        .unwrap();
    }
    for &op in script.iter().chain(function) {
        code.emit(op).unwrap();
    }
    ready(code.finish(&Storage, &mut guard))
}

/// Enumeration cursors cannot escape into ordinary operations, including
/// contiguous windows, regardless of the order in which slots are used.
#[test]
fn private_cursors() {
    let options = CompileOptions::default();
    let src = Register(0);
    let dst = Register(1);
    let ret = Instruction::Return { src };
    let start = |slot| Instruction::ForInStart {
        dst: Cursor(slot),
        object: src,
    };
    let next = Instruction::ForInNext {
        dst,
        enumerator: Cursor(1),
    };
    let last = Instruction::Return { src: Register(3) };
    let valid = verify_regions(options, &[start(1), next, ret], &[last]).unwrap();
    assert_eq!(valid.instruction(Target(1)), Some(next));
    verify_regions(options, &[last], &[start(1), next, ret]).unwrap();
    let call = |count| Instruction::Call {
        dst,
        callee: src,
        count,
    };
    verify_regions(options, &[call(0), start(1), ret], &[]).unwrap();
    for ops in [
        [start(0), next, last],
        [last, start(0), ret],
        [start(3), next, ret],
        [start(4), next, ret],
        [start(u32::MAX), next, ret],
        [call(1), start(1), ret],
        [next, call(1), ret],
        [
            Instruction::CopyDataProperties { dst, src, count: 2 },
            next,
            ret,
        ],
        [
            Instruction::Construct {
                dst,
                callee: src,
                count: 2,
            },
            next,
            ret,
        ],
        [
            Instruction::CallEval {
                dst,
                callee: src,
                count: 1,
                strict: false,
            },
            next,
            ret,
        ],
        [
            next,
            Instruction::Move {
                dst,
                src: Register(2),
            },
            ret,
        ],
        [Instruction::NewObject { dst: Register(2) }, next, ret],
    ] {
        assert!(
            matches!(
                verify_regions(options, &ops, &[]),
                Err(Fault::Bytecode(BytecodeError::Operand))
            ),
            "{ops:?}"
        );
    }
    assert_eq!(Cursor(0).register(0), None);
    assert_eq!(Cursor(u32::MAX).register(u32::MAX), None);
    assert_eq!(Cursor(1).register(4), Some(Register(2)));
}

/// Only script entry may request global function or Annex B declarations.
/// Only the latter require a sloppy context.
#[test]
fn global_declarations() {
    let sloppy = CompileOptions::default();
    let strict = CompileOptions {
        strict: true,
        ..sloppy
    };
    let module = CompileOptions {
        goal: Goal::Module,
        ..sloppy
    };
    let name = ConstantId(0);
    let ret = Instruction::Return { src: Register(0) };
    for kind in [Declaration::LegacyVar, Declaration::GlobalFunction] {
        let declare = Instruction::Declare { name, kind };
        let prologue = [declare, ret];
        verify_regions(sloppy, &prologue, &[]).unwrap();
        assert_eq!(
            verify_regions(strict, &prologue, &[]).is_ok(),
            kind == Declaration::GlobalFunction
        );
        assert!(verify_regions(module, &prologue, &[]).is_err());
        assert!(verify_regions(sloppy, &[ret], &prologue).is_err());
        assert!(verify_regions(sloppy, &[Instruction::EnterScope, declare, ret], &[]).is_err());
    }
}

/// A function may start one body prologue, even after parameter expressions.
/// Both normal and exceptional edges must respect the transition.
#[test]
fn body_entry() {
    let options = CompileOptions::default();
    let src = Register(0);
    let ret = Instruction::Return { src };
    let enter = Instruction::EnterBody {
        parameter_expressions: true,
    };
    let reuse = Instruction::EnterBody {
        parameter_expressions: false,
    };
    let name = ConstantId(0);
    let declare = Instruction::Declare {
        kind: Declaration::BodyVarCopy,
        name,
    };
    let jump = |pc| Instruction::Jump { target: Target(pc) };
    let handler = Instruction::Handler {
        target: Target(3),
        dst: src,
        scopes: 0,
    };
    let valid = verify_regions(options, &[ret], &[jump(2), enter, declare, ret]).unwrap();
    assert_eq!(valid.instruction(Target(2)), Some(enter));
    verify_regions(options, &[ret], &[reuse, ret]).unwrap();
    assert!(verify_regions(options, &[reuse, ret], &[]).is_err());
    for body in [
        [enter, reuse, ret],
        [jump(3), enter, ret],
        [enter, jump(1), ret],
        [handler, enter, ret],
        [
            enter,
            Instruction::Arguments {
                dst: src,
                mapped: false,
            },
            ret,
        ],
    ] {
        assert!(verify_regions(options, &[ret], &body).is_err());
    }
}

/// Legacy block-function assignments derive their destination from the
/// running frame and are never valid in strict code or modules.
#[test]
fn block_function_store() {
    let options = CompileOptions::default();
    let src = Register(0);
    let ret = Instruction::Return { src };
    let store = Instruction::StoreBlockFunction {
        name: ConstantId(0),
        src,
    };
    let block = [Instruction::EnterScope, store, Instruction::LeaveScope, ret];
    verify_regions(options, &block, &block).unwrap();
    for options in [
        CompileOptions {
            strict: true,
            ..options
        },
        CompileOptions {
            goal: Goal::Module,
            ..options
        },
    ] {
        assert!(verify_regions(options, &block, &[]).is_err());
        assert!(verify_regions(options, &[ret], &block).is_err());
    }
}

/// Async iteration may appear in the body of a module or async function.
/// The iterator, cached next method and destination are ordinary registers.
#[test]
fn asynchronous_iteration() {
    let src = Register(0);
    let ret = Instruction::Return { src };
    let key = Instruction::AsyncIteratorKey { dst: src };
    let adapt = |dst, iterator, next| Instruction::AsyncFromSync {
        dst,
        iterator,
        next,
    };
    let script = CompileOptions::default();
    let module = CompileOptions {
        goal: Goal::Module,
        ..script
    };
    let code = [key, adapt(src, src, src), ret];
    verify_regions(module, &code, &[]).unwrap();
    assert!(verify_regions(module, &[ret], &code).is_err());
    assert!(verify_regions(script, &code, &[]).is_err());
    let bad = Register(4);
    for invalid in [
        adapt(bad, src, src),
        adapt(src, bad, src),
        adapt(src, src, bad),
    ] {
        assert!(verify_regions(module, &[invalid, ret], &[]).is_err());
    }
}

/// Synchronous resource cleanup needs no suspension context. All inputs,
/// including both suppressed and new errors, must be ordinary registers.
#[test]
fn resource_cleanup() {
    let src = Register(0);
    let ret = Instruction::Return { src };
    let key = |asynchronous| Instruction::DisposeKey {
        dst: src,
        asynchronous,
    };
    let error = Instruction::SuppressedError {
        dst: src,
        error: src,
        suppressed: Register(3),
    };
    let callable = Instruction::RequireCallable { src };
    let script = CompileOptions::default();
    let module = CompileOptions {
        goal: Goal::Module,
        ..script
    };
    verify_regions(script, &[key(false), callable, error, ret], &[]).unwrap();
    verify_regions(module, &[key(true), callable, error, ret], &[]).unwrap();
    assert!(verify_regions(script, &[key(true), ret], &[]).is_err());
    let cursor = Instruction::ForInStart {
        dst: Cursor(0),
        object: src,
    };
    assert!(verify_regions(module, &[cursor, error, ret], &[]).is_err());
}

/// Neither a forged lexical name nor the saved reference itself can pass
/// to ordinary value operands. Only the creating instruction names a binding.
#[test]
fn saved_names() {
    let dst = Register(0);
    let reference = Cursor(0);
    let resolve = |name| Instruction::ResolveName {
        dst: reference,
        name,
    };
    let get = Instruction::GetResolved {
        dst,
        reference,
        strict: false,
    };
    let put = |strict| Instruction::PutResolved {
        reference,
        value: dst,
        strict,
    };
    let ret = Instruction::Return { src: dst };
    let strict = CompileOptions {
        strict: true,
        ..CompileOptions::default()
    };
    let base = Instruction::WithBase { dst, reference };
    let code = [resolve(ConstantId(0)), get, base, put(true), ret];
    assert_eq!(Cursor(1).pair(4), Some([Register(2), Register(1)]));
    assert_eq!(Cursor(0).pair(1), None);
    assert_eq!(Cursor(u32::MAX).pair(u32::MAX), None);
    let program = verify_regions(strict, &code, &[]).unwrap();
    for (index, op) in (0..).zip(code) {
        assert_eq!(program.instruction(Target(index)), Some(op));
    }
    for invalid in [
        resolve(ConstantId(1)),
        put(false),
        Instruction::WithBase {
            dst: Register(2),
            reference,
        },
        Instruction::GetResolved {
            dst: Register(2),
            reference,
            strict: false,
        },
        Instruction::PutResolved {
            reference,
            value: Register(2),
            strict: true,
        },
        Instruction::Return { src: Register(2) },
        Instruction::GetResolved {
            dst: Register(3),
            reference,
            strict: false,
        },
        Instruction::PutResolved {
            value: Register(3),
            reference,
            strict: true,
        },
        Instruction::Return { src: Register(3) },
        Instruction::ResolveName {
            dst: Cursor(4),
            name: ConstantId(0),
        },
    ] {
        assert!(verify_regions(strict, &[code[0], invalid, ret], &[]).is_err());
    }
}

fn field_class(
    body: &[Instruction],
    initializer: Function,
) -> Result<Program<Vec<u8>>, Fault<TryReserveError>> {
    let src = Register(0);
    let ret = Instruction::Return { src };
    let count = u32::try_from(body.len()).unwrap();
    let layout = Layout {
        registers: 1,
        constants: 1,
        instructions: 3 + count,
    };
    let sections = Sections {
        functions: 2,
        ..Sections::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let (mut code, mut guard) = ready(Builder::with_sections(
        &Storage,
        &mut budget,
        "",
        CompileOptions::default(),
        layout,
        sections,
    ))?;
    code.constant(Constant::String(Text { start: 0, len: 0 }))
        .unwrap();
    code.function(Function {
        entry: Target(2),
        kind: FunctionKind::Class,
        strict: true,
        ..initializer
    })
    .unwrap();
    let function = code
        .function(Function {
            entry: Target(2 + count),
            ..initializer
        })
        .unwrap();
    code.emit(Instruction::AddField {
        class: src,
        key: src,
        function,
    })
    .unwrap();
    code.emit(ret).unwrap();
    for &op in body {
        code.emit(op).unwrap();
    }
    code.emit(ret).unwrap();
    ready(code.finish(&Storage, &mut guard))
}

/// Captured public field initializers have strict, anonymous zero-arity
/// metadata. A constructor must invoke the prefix once and in order.
#[test]
fn field_initializers() {
    let init = Function {
        entry: Target(0),
        kind: FunctionKind::Initializer,
        strict: true,
        length: 0,
        registers: 1,
        name: None,
        source_start: 0,
        source_end: 0,
    };
    assert!(FunctionKind::Normal.is_constructor());
    assert!(FunctionKind::Class.is_constructor());
    assert!(!init.kind.is_constructor());
    assert!(!FunctionKind::Generator.is_constructor());
    let ret = Instruction::Return { src: Register(0) };
    let run = |index| Instruction::RunField { index };
    let declaration = Instruction::Declare {
        kind: Declaration::Var,
        name: ConstantId(0),
    };
    let body = [run(0), run(1), declaration, ret];
    let valid = field_class(&body, init).unwrap();
    assert_eq!(valid.instruction(Target(3)), Some(run(1)));
    for bad in [
        Function {
            kind: FunctionKind::Normal,
            ..init
        },
        Function {
            strict: false,
            ..init
        },
        Function { length: 1, ..init },
        Function {
            name: Some(ConstantId(0)),
            ..init
        },
    ] {
        assert!(field_class(&body, bad).is_err());
    }
    for bad in [
        [run(1), run(2), ret],
        [run(0), run(0), ret],
        [declaration, run(1), ret],
        [run(0), Instruction::Jump { target: Target(2) }, ret],
    ] {
        assert!(field_class(&bad, init).is_err());
    }
    assert!(verify_regions(CompileOptions::default(), &[run(0), ret], &[]).is_err());
    assert!(verify_regions(CompileOptions::default(), &[ret], &[run(0), ret]).is_err());
}

/// An object environment is sloppy-only, and declaration prologues must
/// address a separate lexical scope instead of the binding object.
#[test]
fn with_environments() {
    let src = Register(0);
    let enter = Instruction::EnterWith { object: src };
    let leave = Instruction::LeaveScope;
    let ret = Instruction::Return { src };
    let options = CompileOptions::default();
    let declare = Instruction::Declare {
        kind: Declaration::Let,
        name: ConstantId(0),
    };
    let code = [enter, Instruction::EnterScope, declare, leave, leave, ret];
    verify_regions(options, &code, &code).unwrap();
    assert!(verify_regions(options, &[enter, declare, ret], &[]).is_err());
    for options in [
        CompileOptions {
            strict: true,
            ..options
        },
        CompileOptions {
            goal: Goal::Module,
            ..options
        },
    ] {
        assert!(verify_regions(options, &code, &[]).is_err());
        assert!(verify_regions(options, &[ret], &code).is_err());
    }
}

/// A private argument list cannot overlap a callee, receiver, result
/// or appended value. Strict eval requires a strict call-site selector.
#[test]
fn argument_lists() {
    use jillclimb_bytecode::CallKind;
    let src = Register(0);
    let ret = Instruction::Return { src };
    let list = Cursor(0);
    let start = Instruction::StartList { list };
    let append = Instruction::AppendList { list, value: src };
    let call = |kind, callee| Instruction::CallList {
        dst: src,
        callee: Register(callee),
        list,
        kind,
    };
    let strict = CompileOptions {
        strict: true,
        ..CompileOptions::default()
    };
    for (kind, callee, valid) in [
        (CallKind::Construct, 2, true),
        (CallKind::Call, 1, true),
        (CallKind::Call, 2, false),
        (CallKind::Call, u32::MAX, false),
        (CallKind::Construct, 3, false),
        (CallKind::StrictEval, 1, true),
        (CallKind::Eval, 1, false),
    ] {
        let ops = [start, append, call(kind, callee), ret];
        let program = verify_regions(strict, &ops, &[]);
        assert_eq!(program.is_ok(), valid);
        if let Ok(program) = program {
            for (pc, op) in (0..).zip(ops) {
                assert_eq!(program.instruction(Target(pc)), Some(op));
            }
        }
    }
    verify_regions(
        CompileOptions::default(),
        &[start, call(CallKind::Eval, 0), ret],
        &[],
    )
    .unwrap();
    let bad = Instruction::AppendList {
        list,
        value: Register(3),
    };
    assert!(verify_regions(strict, &[start, bad, ret], &[]).is_err());
    let result = Instruction::DisposeResult {
        dst: src,
        rejected: true,
    };
    assert!(verify_regions(strict, &[result, ret], &[]).is_err());
    let module = CompileOptions {
        goal: Goal::Module,
        ..strict
    };
    verify_regions(module, &[result, ret], &[]).unwrap();
}

/// Dynamic imports are valid in all goals. No operand, even one in an
/// unreachable function body, may address a private or nonexistent slot.
#[test]
fn import_call_registers() {
    let src = Register(0);
    let start = Instruction::StartList { list: Cursor(0) };
    let ret = Instruction::Return { src };
    for goal in [Goal::Script, Goal::Module, Goal::Eval] {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        for phase in [
            ImportPhase::Evaluation,
            ImportPhase::Source,
            ImportPhase::Deferred,
        ] {
            let import = |dst, specifier, options| Instruction::ImportCall {
                dst,
                specifier,
                options,
                phase,
            };
            let mut valid = import(src, Register(1), Register(2));
            if phase == ImportPhase::Source {
                assert!(verify_regions(options, &[start, valid, ret], &[]).is_err());
                valid = import(src, Register(1), src);
            }
            let code = [start, valid, ret];
            let program = verify_regions(options, &code, &code).unwrap();
            for pc in [Target(1), Target(4)] {
                assert_eq!(program.instruction(pc), Some(valid));
            }
            for invalid in [Register(3), Register(4), Register(u32::MAX)] {
                for op in [
                    import(invalid, src, src),
                    import(src, invalid, src),
                    import(src, src, invalid),
                ] {
                    let code = [start, ret, op, ret];
                    assert!(verify_regions(options, &code, &[]).is_err());
                    assert!(verify_regions(options, &[ret], &code).is_err());
                }
            }
        }
    }
}

/// Unknown selectors never default to ordinary imports.
#[test]
fn packed_import_phase() {
    let mut bytes = [0; INSTRUCTION_BYTES];
    for (tag, phase) in [
        (0, ImportPhase::Evaluation),
        (1, ImportPhase::Source),
        (2, ImportPhase::Deferred),
    ] {
        let op = Instruction::ImportCall {
            dst: Register(1),
            specifier: Register(2),
            options: Register(1),
            phase,
        };
        op.encode(&mut bytes).unwrap();
        assert_eq!(bytes[1], tag);
        assert_eq!(Instruction::decode(&bytes), Some(op));
    }
    for invalid in 3..=u8::MAX {
        bytes[1] = invalid;
        assert_eq!(Instruction::decode(&bytes), None);
    }
}

/// A nested function inherits its module goal. No script or eval region
/// may access import.meta, including code after an unconditional return.
#[test]
fn import_meta_is_module_local() {
    let src = Register(0);
    let meta = Instruction::ImportMeta { dst: src };
    let ret = Instruction::Return { src };
    let module = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let code = [meta, ret];
    let program = verify_regions(module, &code, &code).unwrap();
    for target in [Target(0), Target(2)] {
        assert_eq!(program.instruction(target), Some(meta));
    }
    for goal in [Goal::Script, Goal::Eval] {
        let options = CompileOptions { goal, ..module };
        assert!(verify_regions(options, &code, &[]).is_err());
        assert!(verify_regions(options, &[ret], &[ret, meta, ret]).is_err());
    }
    for dst in [Register(3), Register(4), Register(u32::MAX)] {
        let invalid = [
            Instruction::StartList { list: Cursor(0) },
            Instruction::ImportMeta { dst },
            ret,
        ];
        assert!(verify_regions(module, &invalid, &[]).is_err());
        assert!(verify_regions(module, &[ret], &invalid).is_err());
    }
}

/// Explicit strict regions cannot import sloppy selectors. Strict operations
/// remain usable in a sloppy program, for example inside a class definition.
#[test]
fn strict_selectors() {
    let src = Register(0);
    let name = ConstantId(0);
    let ret = Instruction::Return { src };
    for goal in [Goal::Script, Goal::Module, Goal::Eval] {
        for forced in [false, true] {
            let options = CompileOptions {
                goal,
                strict: forced,
            };
            for strict in [false, true] {
                let valid = strict || (!forced && goal != Goal::Module);
                for op in [
                    Instruction::StoreName { name, src, strict },
                    Instruction::PutResolved {
                        reference: Cursor(0),
                        value: src,
                        strict,
                    },
                    Instruction::SetProperty {
                        object: src,
                        key: src,
                        value: src,
                        strict,
                    },
                    Instruction::DeleteProperty {
                        dst: src,
                        object: src,
                        key: src,
                        strict,
                    },
                    Instruction::CallEval {
                        dst: src,
                        callee: src,
                        count: 0,
                        strict,
                    },
                ] {
                    assert_eq!(verify_regions(options, &[op, ret], &[]).is_ok(), valid);
                    assert_eq!(
                        verify_regions(options, &[ret], &[ret, op, ret]).is_ok(),
                        valid
                    );
                }
            }
        }
    }
}

/// Only method-like environments, arrows and direct eval can use a
/// super property. A normal function creates its own this environment.
#[test]
fn super_regions() {
    let reference = Register(0);
    let dst = Register(3);
    let ret = Instruction::Return { src: reference };
    let code = [
        Instruction::GeneratorStart,
        Instruction::SuperBase { dst: Register(2) },
        Instruction::GetSuper { dst, reference },
        Instruction::SetSuper {
            reference,
            value: dst,
            strict: true,
        },
        Instruction::DeleteSuper,
    ];
    for goal in [Goal::Script, Goal::Module, Goal::Eval] {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        assert_eq!(
            verify_regions(options, &code[1..], &[]).is_ok(),
            goal == Goal::Eval
        );
        for kind in [
            FunctionKind::Class,
            FunctionKind::Initializer,
            FunctionKind::Arrow,
            FunctionKind::AsyncArrow,
            FunctionKind::Method,
            FunctionKind::AsyncMethod,
            FunctionKind::GeneratorMethod,
            FunctionKind::AsyncGeneratorMethod,
        ] {
            let body = if kind.is_generator() {
                &code[..]
            } else {
                &code[1..]
            };
            let program = verify_kind(options, &[ret], kind, body).unwrap();
            for (pc, op) in (1..).zip(body) {
                assert_eq!(program.instruction(Target(pc)), Some(*op));
            }
        }
        for op in &code[1..] {
            assert!(verify_regions(options, &[ret], &[ret, *op, ret]).is_err());
        }
    }
}

/// Super references occupy a checked three-register window. Even a
/// later private cursor cannot overlap that window or the value.
#[test]
fn super_windows() {
    let dst = Register(0);
    let ret = Instruction::Return { src: dst };
    let private = Instruction::StartList { list: Cursor(0) };
    let options = CompileOptions {
        goal: Goal::Eval,
        strict: false,
    };
    for first in [0, 1, 2, u32::MAX] {
        let reference = Register(first);
        for op in [
            Instruction::GetSuper { dst, reference },
            Instruction::SetSuper {
                reference,
                value: dst,
                strict: false,
            },
        ] {
            assert_eq!(verify_regions(options, &[op, ret], &[]).is_ok(), first < 2);
            assert_eq!(
                verify_regions(options, &[op, private, ret], &[]).is_ok(),
                first == 0
            );
        }
    }
    for op in [
        Instruction::SuperBase { dst: Register(3) },
        Instruction::GetSuper {
            dst: Register(3),
            reference: dst,
        },
        Instruction::SetSuper {
            value: Register(3),
            reference: dst,
            strict: true,
        },
    ] {
        assert!(verify_regions(options, &[private, op, ret], &[]).is_err());
    }
    let set = Instruction::SetSuper {
        reference: dst,
        value: dst,
        strict: false,
    };
    assert!(verify_kind(options, &[ret], FunctionKind::Class, &[set, ret]).is_err());
}

/// Deleting a super reference always throws. Its handler is reachable
/// at the saved depth and there is no normal fallthrough edge.
#[test]
fn super_deletion_unwinds() {
    let dst = Register(0);
    let options = CompileOptions {
        goal: Goal::Eval,
        strict: true,
    };
    let mut code = [
        Instruction::EnterScope,
        Instruction::Handler {
            target: Target(4),
            dst,
            scopes: 0,
        },
        Instruction::DeleteSuper,
        Instruction::EnterScope,
        Instruction::Move { dst, src: dst },
        Instruction::Return { src: dst },
    ];
    verify_regions(options, &code, &[]).unwrap();
    code[4] = Instruction::LeaveScope;
    assert!(verify_regions(options, &code, &[]).is_err());
}

/// A derived constructor has a strict entry marker and a heritage-bearing
/// closure. Base-class field prologues and ordinary closure forms are invalid.
#[test]
fn derived_heritage() {
    let kind = FunctionKind::DerivedClass;
    let dst = Register(0);
    let function = FunctionId(0);
    let ret = Instruction::Return { src: dst };
    let start = Instruction::DerivedStart { fields: 1 };
    let options = CompileOptions {
        strict: true,
        ..CompileOptions::default()
    };
    let closure = |first, named| Instruction::DerivedClosure {
        dst,
        function,
        heritage: Register(first),
        named,
    };
    let script = [
        Instruction::PrepareHeritage {
            dst: Register(2),
            parent: Register(1),
        },
        closure(1, true),
        ret,
    ];
    let body = [start, Instruction::SuperBase { dst }, ret];
    assert!(kind.is_class() && kind.is_constructor());
    let program = verify_kind(options, &script, kind, &body).unwrap();
    for (pc, op) in (0..).zip(script.into_iter().chain(body)) {
        assert_eq!(program.instruction(Target(pc)), Some(op));
    }
    verify_kind(options, &[closure(2, false), ret], kind, &body).unwrap();
    for bad in [
        closure(2, true),
        closure(3, false),
        closure(u32::MAX, false),
        Instruction::Closure { dst, function },
        Instruction::NamedClosure {
            dst,
            key: dst,
            function,
        },
        Instruction::PrepareHeritage {
            dst,
            parent: Register(4),
        },
    ] {
        assert!(verify_kind(options, &[bad, ret], kind, &body).is_err());
    }
    for bad in [
        [start, start, ret],
        [ret, start, ret],
        [Instruction::DerivedStart { fields: u32::MAX }, ret, ret],
        [start, Instruction::RunField { index: 0 }, ret],
        [start, Instruction::Jump { target: Target(3) }, ret],
    ] {
        assert!(verify_kind(options, &script, kind, &bad).is_err());
    }
    assert!(verify_kind(options, &script, kind, &[ret]).is_err());
    assert!(verify_kind(options, &script, FunctionKind::Class, &[ret]).is_err());
    assert!(verify_kind(CompileOptions::default(), &script, kind, &body).is_err());
    let list = Instruction::StartList { list: Cursor(0) };
    assert!(verify_kind(options, &[list, closure(1, true), ret], kind, &body).is_err());
}

/// Explicit and spread super calls bind only their own successful result.
/// No branch or exception edge may enter the binding step independently.
#[test]
fn derived_bindings() {
    let options = CompileOptions {
        goal: Goal::Eval,
        strict: true,
    };
    let dst = Register(0);
    let callee = Register(2);
    let ret = Instruction::Return { src: dst };
    let prepare = Instruction::SuperConstructor { dst: callee };
    let bind = Instruction::BindThis { src: dst };
    let start = Instruction::DerivedStart { fields: 0 };
    for call in [
        Instruction::ConstructSuper {
            dst,
            callee,
            count: 1,
        },
        Instruction::CallList {
            dst,
            callee,
            list: Cursor(0),
            kind: jillclimb_bytecode::CallKind::Super,
        },
    ] {
        let code = [start, prepare, call, bind, ret];
        verify_kind(options, &[ret], FunctionKind::DerivedClass, &code).unwrap();
        for kind in [FunctionKind::Arrow, FunctionKind::AsyncArrow] {
            verify_kind(options, &[ret], kind, &code[1..]).unwrap();
        }
        verify_regions(options, &code[1..], &[]).unwrap();
        for kind in [
            FunctionKind::Normal,
            FunctionKind::Class,
            FunctionKind::Method,
        ] {
            assert!(verify_kind(options, &[ret], kind, &code[1..]).is_err());
        }
        assert!(verify_regions(CompileOptions::default(), &code[1..], &[]).is_err());
        for bad in [
            [call, Instruction::BindThis { src: callee }, ret],
            [prepare, bind, ret],
            [call, ret, ret],
            [ret, call, ret],
        ] {
            assert!(verify_regions(options, &bad, &[]).is_err());
        }
        let target = Target(2);
        for edge in [
            Instruction::Jump { target },
            Instruction::Branch {
                target,
                test: dst,
                when: Condition::Truthy,
            },
            Instruction::Handler {
                target,
                dst,
                scopes: 0,
            },
        ] {
            assert!(verify_regions(options, &[edge, call, bind, ret], &[]).is_err());
        }
    }
    for count in [2, u32::MAX] {
        let call = Instruction::ConstructSuper { dst, callee, count };
        assert!(verify_regions(options, &[call, bind, ret], &[]).is_err());
    }
}

/// Only the implicit derived entry can forward the original argument list.
/// The captured constructor and result must agree with both adjacent steps.
#[test]
fn implicit_super_forwarding() {
    let dst = Register(0);
    let callee = Register(1);
    let options = CompileOptions {
        goal: Goal::Eval,
        strict: true,
    };
    let ret = Instruction::Return { src: dst };
    let body = [
        Instruction::DerivedStart { fields: 0 },
        Instruction::SuperConstructor { dst: callee },
        Instruction::ForwardSuper { dst, callee },
        Instruction::BindThis { src: dst },
        ret,
    ];
    let kind = FunctionKind::DerivedClass;
    verify_kind(options, &[ret], kind, &body).unwrap();
    assert!(verify_regions(options, &body[1..], &[]).is_err());
    assert!(verify_kind(options, &[ret], FunctionKind::Arrow, &body[1..]).is_err());
    for (index, bad) in [
        (1, Instruction::SuperConstructor { dst }),
        (1, Instruction::This { dst: callee }),
        (3, Instruction::BindThis { src: callee }),
        (4, Instruction::Jump { target: Target(2) }),
        (4, Instruction::Jump { target: Target(3) }),
    ] {
        let mut code = body;
        code[index] = bad;
        assert!(verify_kind(options, &[ret], kind, &code).is_err());
    }
}

/// The four-slot model agrees with verification for all ordinary,
/// spread and implicit windows, including private overlap and overflow.
#[test]
fn super_call_windows() {
    let opts = CompileOptions {
        strict: true,
        ..CompileOptions::default()
    };
    let ret = Instruction::Return { src: Register(0) };
    let slots = [0, 1, 2, 3, 4, u32::MAX];
    for target in slots {
        for result in slots {
            for bound in slots {
                for extra in slots {
                    let dst = Register(result);
                    let callee = Register(target);
                    let variants = [
                        (
                            Instruction::ConstructSuper {
                                dst,
                                callee,
                                count: extra,
                            },
                            target,
                            u64::from(target) + u64::from(extra) < 4,
                        ),
                        (
                            Instruction::ForwardSuper { dst, callee },
                            extra,
                            extra == target,
                        ),
                        (
                            Instruction::CallList {
                                dst,
                                callee,
                                list: Cursor(extra),
                                kind: jillclimb_bytecode::CallKind::Super,
                            },
                            target,
                            u64::from(extra) + u64::from(result.max(target)) < 3,
                        ),
                    ];
                    for (call, source, window) in variants {
                        let body = [
                            Instruction::DerivedStart { fields: 0 },
                            Instruction::SuperConstructor {
                                dst: Register(source),
                            },
                            call,
                            Instruction::BindThis {
                                src: Register(bound),
                            },
                            ret,
                        ];
                        let valid = window && target < 4 && result < 4 && bound == result;
                        assert_eq!(
                            verify_kind(opts, &[ret], FunctionKind::DerivedClass, &body).is_ok(),
                            valid,
                            "{call:?} with source {source}, bound {bound}"
                        );
                    }
                }
            }
        }
    }
}

/// Pattern diagnostics cannot read out of bounds or split a source
/// character. A property name must refer to a string or an absent name.
#[test]
fn pattern_locations() {
    let src = Register(0);
    let verify = |instruction| {
        let layout = Layout {
            registers: 1,
            constants: 1,
            instructions: 2,
        };
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut guard) = ready(Builder::with_sections(
            &Storage,
            &mut budget,
            include_str!("bytecode_cases/pattern_locations_source.raw.js"),
            CompileOptions::default(),
            layout,
            Sections::default(),
        ))
        .unwrap();
        code.constant(Constant::Number(0.0)).unwrap();
        code.emit(instruction).unwrap();
        code.emit(Instruction::Return { src }).unwrap();
        ready(code.finish(&Storage, &mut guard))
    };
    verify(Instruction::PatternNext {
        src,
        start: 0,
        end: 4,
    })
    .unwrap();
    for (start, end) in [(0, 0), (0, 2), (2, 4), (3, 1), (1, u32::MAX)] {
        assert!(matches!(
            verify(Instruction::PatternNext { src, start, end }),
            Err(Fault::Bytecode(BytecodeError::Operand))
        ));
    }
    for property in [ConstantId(0), ConstantId(1)] {
        assert!(matches!(
            verify(Instruction::RequireCoercible { src, property }),
            Err(Fault::Bytecode(BytecodeError::Operand))
        ));
    }
}
