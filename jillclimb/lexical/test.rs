#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{
    Builder, CodeHost, CompileOptions, Constant, ConstantId, Instruction, Layout, Program,
    Register, Text,
};
use heap::{Heap, HeapHost, HeapSlot};
use lexical::{intern_name, intern_text};
use policy::{Budget, Fault, Host, Policy};

struct Local;

impl Host for Local {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

impl CodeHost for Local {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Self::Error> {
        Ok(vec![0; bytes])
    }
}

impl HeapHost for Local {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, slots: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); slots])
    }
    async fn string_units(&self, units: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(vec![0; units])
    }
}

fn run<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

fn program(
    units: &[u16],
    constants: &[Constant],
    instructions: &[Instruction],
) -> Program<Vec<u8>> {
    let layout = Layout {
        registers: 1,
        constants: u32::try_from(constants.len()).unwrap(),
        instructions: u32::try_from(instructions.len() + 1).unwrap(),
    };
    let mut budget = Budget::new(&Policy::default());
    let (mut code, mut memory) = run(Builder::with_text(
        &Local,
        &mut budget,
        "",
        CompileOptions::default(),
        layout,
        units.len().try_into().unwrap(),
    ))
    .unwrap();
    for unit in units {
        code.unit(*unit).unwrap();
    }
    for constant in constants {
        code.constant(*constant).unwrap();
    }
    for instruction in instructions {
        code.emit(*instruction).unwrap();
    }
    code.emit(Instruction::Return { src: Register(0) }).unwrap();
    code.finish(&Local, &mut memory).unwrap()
}

/// Materialization preserves unpaired surrogates and interns identical
/// constants by content. Each realm uses its own IDs for the same program.
#[test]
fn decoded_names_and_literals() {
    let a = Text { start: 0, len: 2 };
    let b = Text { start: 2, len: 2 };
    let code = program(
        &[0xd800, 0, 0xd800, 0],
        &[Constant::String(a), Constant::String(b), Constant::Null],
        &[],
    );
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let first = run(intern_text(&Local, &mut budget, &mut heap, &code, a)).unwrap();
    let second = run(intern_name(
        &Local,
        &mut budget,
        &mut heap,
        &code,
        ConstantId(1),
    ))
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(heap.string(first).unwrap(), &[0xd800, 0]);
    for bad in [ConstantId(2), ConstantId(3)] {
        assert_eq!(
            run(intern_name(&Local, &mut budget, &mut heap, &code, bad)),
            Err(Fault::InvalidState)
        );
    }
    let mut budget = Budget::new(&Policy::default());
    let mut other = Heap::new();
    run(other.reserve(&Local, &mut budget, 1, 0)).unwrap();
    other.create_symbol(&Local, &mut budget, None).unwrap();
    let third = run(intern_text(&Local, &mut budget, &mut other, &code, a)).unwrap();
    assert_ne!(first, third);
    assert_eq!(heap.string(first), other.string(third));
}
