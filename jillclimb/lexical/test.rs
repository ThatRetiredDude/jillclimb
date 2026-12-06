#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{
    Builder, CodeHost, CompileOptions, Constant, ConstantId, Instruction, Layout, Program,
    Register, Text,
};
use call::ErrorKind;
use environment::{BindingKind, EnvironmentHost, EnvironmentId, EnvironmentSlot, Environments};
use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use lexical::{Access, Bindings, intern_name, intern_text};
use policy::{Budget, Fault, Host, Policy};
use property::{Descriptor, Kind};
use value::{PropertyKey, Value};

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

impl EnvironmentHost for Local {
    type EnvironmentBuffer = Vec<EnvironmentSlot>;
    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        Ok(vec![EnvironmentSlot::default(); slots])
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

fn global() -> (Heap<Local>, Environments<Local>, Budget) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    run(heap.reserve(&Local, &mut budget, roots + 8, 12)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let global = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    (heap, Environments::new(), budget)
}

/// Missing, initialized and uninitialized names behave differently in
/// strict writes and typeof. Lexicals mask configurable properties.
#[test]
fn local_and_global() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&Local, &mut budget, "unknown").unwrap();
    run(env.reserve(&Local, &mut budget, 1)).unwrap();
    let mut b = Bindings {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Undefined));
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        run(b.store(name, Value::Null, true)).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        run(b.store(name, Value::Null, false)).unwrap(),
        Access::Value(Value::Null)
    );
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Null));
    assert!(b.delete(name).unwrap());
    run(b.store(name, Value::Null, false)).unwrap();
    b.env
        .create(b.host, b.budget, b.scope, name, BindingKind::Immutable)
        .unwrap();
    assert_eq!(
        b.load(name, true).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert!(!b.delete(name).unwrap());
    b.initialize(name, Value::Undefined).unwrap();
    assert_eq!(
        run(b.store(name, Value::Null, false)).unwrap(),
        Access::Error(ErrorKind::Type)
    );
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Value(Value::Undefined)
    );
}

/// Read-only global properties ignore sloppy writes, reject strict
/// writes, and cannot be deleted when non-configurable.
#[test]
fn global_attributes() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&Local, &mut budget, "locked").unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let data = Descriptor {
        enumerable: true,
        configurable: false,
        kind: Kind::Data {
            value: Value::Null,
            writable: false,
        },
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            global,
            PropertyKey::String(name),
            data.into()
        )
        .unwrap()
    );
    let mut b = Bindings {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    assert_eq!(
        run(b.store(name, Value::Undefined, true)).unwrap(),
        Access::Error(ErrorKind::Type)
    );
    assert_eq!(
        run(b.store(name, Value::Undefined, false)).unwrap(),
        Access::Value(Value::Undefined)
    );
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Null));
    assert!(!b.delete(name).unwrap());
}

/// Global declarations publish as a group. Duplicate var declarations
/// create one non-configurable property and never reset an existing value.
#[test]
fn script_prologues() {
    let (mut heap, mut env, mut budget) = global();
    let mut b = Bindings {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    let x = b.heap.intern_str(b.host, b.budget, "x").unwrap();
    let y = b.heap.intern_str(b.host, b.budget, "y").unwrap();
    let vars = Instruction::Declare {
        name: ConstantId(0),
        kind: bytecode::Declaration::Var,
    };
    let first = Instruction::Declare {
        name: ConstantId(0),
        kind: bytecode::Declaration::Let,
    };
    let second = Instruction::Declare {
        name: ConstantId(1),
        kind: bytecode::Declaration::Const,
    };
    let names = [
        Constant::String(Text { start: 0, len: 1 }),
        Constant::String(Text { start: 1, len: 1 }),
    ];
    let make = |decls: &[Instruction]| program(&[120, 121], &names, decls);
    let pc = bytecode::Target(0);
    let code = make(&[vars, vars]);
    assert_eq!(
        run(b.instantiate(&code, pc)).unwrap(),
        Ok(bytecode::Target(2))
    );
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Undefined));
    assert!(!b.delete(x).unwrap());
    run(b.store(x, Value::Null, true)).unwrap();
    run(b.instantiate(&code, pc)).unwrap().unwrap();
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Null));
    assert_eq!(
        run(b.instantiate(&make(&[second, first]), pc)).unwrap(),
        Err(ErrorKind::Syntax)
    );
    assert!(b.env.own(b.host, b.budget, b.scope, y).unwrap().is_none());
    run(b.instantiate(&make(&[second]), pc)).unwrap().unwrap();
    assert_eq!(
        b.load(y, true).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
}
