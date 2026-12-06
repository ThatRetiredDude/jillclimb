#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{
    BinaryOp, Builder, CodeHost, CompileOptions, Condition, Constant, ConstantId, Instruction,
    Layout, Register, Target, UnaryOp,
};
use policy::{Budget, Fault, Host, Policy, Resource};

struct Storage;

impl Host for Storage {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Self::Error> {
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(bytes)?;
        buffer.resize(bytes, 0xff);
        Ok(buffer)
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

/// Emission owns its source and preserves operands and negative zero exactly.
#[test]
fn round_trip() {
    let source = String::from("void(-0 + null)");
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
    assert!(builder.constant(Constant::Undefined).is_none());
    assert!(builder.emit(Instruction::Return { src: first }).is_none());
    let program = builder.finish(&Storage, &mut memory).unwrap();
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

/// Incomplete emission and out-of-range accesses never yield a program.
#[test]
fn reject_invalid_image() {
    let mut budget = Budget::new(&Policy::permissive());
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 1,
    };
    for instruction in [None, Some(Instruction::Return { src: Register(1) })] {
        let (mut builder, mut memory) = ready(Builder::new(
            &Storage,
            &mut budget,
            "",
            CompileOptions::default(),
            layout,
        ))
        .unwrap();
        if let Some(instruction) = instruction {
            builder.emit(instruction).unwrap();
        }
        assert!(matches!(
            builder.finish(&Storage, &mut memory),
            Err(Fault::InvalidState)
        ));
        drop(memory);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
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
        let from = builder
            .emit(Instruction::Branch {
                test,
                when,
                target: Target(u32::MAX),
            })
            .unwrap();
        let end = builder.emit(Instruction::Throw { src: test }).unwrap();
        assert!(builder.patch(end, target).is_none());
        builder.patch(from, target).unwrap();
        let result = builder.finish(&Storage, &mut memory);
        if target == end {
            let code = result.unwrap();
            assert_eq!(
                code.instruction(from),
                Some(Instruction::Branch { test, when, target })
            );
        } else {
            assert!(matches!(result, Err(Fault::InvalidState)));
        }
    }
}
