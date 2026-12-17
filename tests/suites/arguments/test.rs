//! Exercise argument instantiation in a real realm with verified function prologues.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_arguments::create;
use jillclimb_bytecode::{
    Builder, CompileOptions, Constant, Declaration, Function, FunctionId, FunctionKind, ImageHost,
    Instruction, Layout, Program, Register, Sections, Target, Text, VerificationHost,
};
use jillclimb_environment::{EnvironmentId, Environments};
use jillclimb_functions::{Closure, Invocation};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_lexical::{Access, Bindings};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_programs::CodeId;
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const FUNCTION: FunctionId = FunctionId(0);

struct Code;

impl Host for Code {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_bytecode::PatternHost for Code {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(count)?;
        slots.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(slots)
    }
}

impl ImageHost for Code {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, size: usize) -> Result<Vec<u8>, Self::Error> {
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(size)?;
        buffer.resize(size, 0);
        Ok(buffer)
    }
}

impl VerificationHost for Code {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(count)?;
        slots.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(slots)
    }
}

struct Realm {
    heap: Heap<Local>,
    env: Environments<Local>,
    budget: Budget,
    scope: EnvironmentId,
    callee: ObjectId,
}

impl Realm {
    fn new(program: &Program<Vec<u8>>) -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut env = Environments::<Local>::new();
        let closure = Closure {
            code: CodeId(0),
            function: FUNCTION,
            environment: EnvironmentId::GLOBAL,
        };
        let meta = program.function(FUNCTION).unwrap();
        let callee = ready(closure.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
        let call = Invocation {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            destination: None,
        };
        let cursor = ready(closure.enter(&Local, &mut budget, &mut heap, &mut env, meta, call))
            .unwrap()
            .unwrap();
        let mut realm = Self {
            heap,
            budget,
            env,
            scope: cursor.base,
            callee,
        };
        if meta.length > 0 {
            ready(realm.bindings().instantiate(program, meta.entry))
                .unwrap()
                .unwrap();
        }
        realm
    }

    fn bindings(&mut self) -> Bindings<'_, Local> {
        Bindings {
            host: &Local,
            budget: &mut self.budget,
            heap: &mut self.heap,
            env: &mut self.env,
            scope: self.scope,
        }
    }

    fn name(&mut self, text: &str) -> StringId {
        self.heap
            .find(
                &Local,
                &mut self.budget,
                &text.encode_utf16().collect::<Vec<_>>(),
            )
            .unwrap()
            .unwrap()
    }

    fn property(&mut self, id: ObjectId, text: &str) -> Descriptor {
        let key = PropertyKey::String(self.name(text));
        self.heap
            .own(&Local, &mut self.budget, id, key)
            .unwrap()
            .unwrap()
    }
}

fn program(params: &[&str], mapped: bool) -> Program<Vec<u8>> {
    let mut budget = Budget::new(&Policy::default());
    let length = u32::try_from(params.len()).unwrap();
    let layout = Layout {
        registers: 1,
        constants: length,
        instructions: 3 + length,
    };
    let units: usize = params.iter().map(|p| p.encode_utf16().count()).sum();
    let sections = Sections {
        functions: 1,
        text_units: u32::try_from(units).unwrap(),
        ..Sections::default()
    };
    let (mut b, mut guard) = ready(Builder::with_sections(
        &Code,
        &mut budget,
        "",
        CompileOptions::default(),
        layout,
        sections,
    ))
    .unwrap();
    b.function(Function {
        kind: FunctionKind::Normal,
        strict: !mapped,
        entry: Target(1),
        registers: 1,
        length,
        name: None,
        source_start: 0,
        source_end: 0,
    })
    .unwrap();
    let ret = Instruction::Return { src: Register(0) };
    b.emit(ret).unwrap();
    let mut start = 0;
    for param in params.iter().rev() {
        let mut len = 0;
        for unit in param.encode_utf16() {
            b.unit(unit).unwrap();
            len += 1;
        }
        let name = b.constant(Constant::String(Text { start, len })).unwrap();
        start += len;
        b.emit(Instruction::Declare {
            name,
            kind: Declaration::Var,
        })
        .unwrap();
    }
    b.emit(Instruction::Arguments {
        dst: Register(0),
        mapped,
    })
    .unwrap();
    b.emit(ret).unwrap();
    ready(b.finish(&Code, &mut guard)).unwrap()
}

fn data(descriptor: Descriptor, enumerable: bool) -> Value {
    assert_eq!(descriptor.enumerable, enumerable);
    assert!(descriptor.configurable);
    let Kind::Data {
        value,
        writable: true,
    } = descriptor.kind
    else {
        panic!("expected a writable data property")
    };
    value
}

/// Non-simple and strict functions use an unmapped object. Its original
/// iterator and restricted callee survive changes to public prototypes.
#[test]
fn unmapped_attributes() {
    let code = program(&["x"], false);
    let mut realm = Realm::new(&code);
    let callee = realm.callee;
    let proto = realm.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    let values = realm.heap.intrinsic(Intrinsic::ArrayValues).unwrap();
    let key = PropertyKey::String(realm.name("values"));
    assert!(
        realm
            .heap
            .delete(&Local, &mut realm.budget, proto, key)
            .unwrap()
    );
    let args = ready(create(
        &mut realm.bindings(),
        &code,
        FUNCTION,
        callee,
        &[Value::Null; 12],
        false,
    ))
    .unwrap();
    assert_eq!(
        realm.heap.kind(args).unwrap(),
        ObjectKind::Arguments { mapped: false }
    );
    assert_eq!(
        realm.heap.prototype(args).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    let x = realm.name("x");
    ready(realm.bindings().store(x, Value::Boolean(true), true)).unwrap();
    assert_eq!(data(realm.property(args, "0"), true), Value::Null);
    assert_eq!(data(realm.property(args, "11"), true), Value::Null);
    assert_eq!(
        data(realm.property(args, "length"), false),
        Value::Number(12.0)
    );
    let iterator = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let descriptor = realm
        .heap
        .own(&Local, &mut realm.budget, args, iterator)
        .unwrap()
        .unwrap();
    assert_eq!(data(descriptor, false), Value::Object(values));
    let descriptor = realm.property(args, "callee");
    let thrower = realm.heap.intrinsic(Intrinsic::ThrowTypeError).unwrap();
    assert!(!descriptor.enumerable && !descriptor.configurable);
    assert!(
        matches!(descriptor.kind, Kind::Accessor { get: Some(getter), set: Some(setter) } if getter == thrower && setter == thrower)
    );
    let caller = PropertyKey::String(realm.name("caller"));
    assert!(
        realm
            .heap
            .own(&Local, &mut realm.budget, args, caller)
            .unwrap()
            .is_none()
    );
}

/// Only the final duplicate aliases a binding, even if that actual is
/// missing. Names compare by decoded code units across distinct constants.
#[test]
fn last_duplicate_only() {
    let code = program(&["𝛂", "𝛃", "𝛂"], true);
    for actual in [&[Value::Null; 2][..], &[Value::Null; 4][..]] {
        let mut realm = Realm::new(&code);
        let callee = realm.callee;
        let args = ready(create(
            &mut realm.bindings(),
            &code,
            FUNCTION,
            callee,
            actual,
            true,
        ))
        .unwrap();
        assert_eq!(
            data(realm.property(args, "callee"), false),
            Value::Object(callee)
        );
        let x = realm.name("𝛂");
        let y = realm.name("𝛃");
        ready(realm.bindings().store(x, Value::Boolean(true), false)).unwrap();
        assert_eq!(data(realm.property(args, "0"), true), Value::Null);
        if actual.len() == 4 {
            assert_eq!(data(realm.property(args, "2"), true), Value::Boolean(true));
            assert_eq!(data(realm.property(args, "3"), true), Value::Null);
        } else {
            let absent = PropertyKey::String(realm.name("2"));
            assert!(
                realm
                    .heap
                    .own(&Local, &mut realm.budget, args, absent)
                    .unwrap()
                    .is_none()
            );
        }
        let key = PropertyKey::String(realm.name("1"));
        assert!(
            realm
                .heap
                .define(
                    &Local,
                    &mut realm.budget,
                    args,
                    key,
                    Partial::value(Value::Number(7.0))
                )
                .unwrap()
        );
        assert_eq!(
            realm.bindings().load(y, false).unwrap(),
            Access::Value(Value::Number(7.0))
        );
        assert!(matches!(
            ready(create(
                &mut realm.bindings(),
                &code,
                FUNCTION,
                callee,
                actual,
                true
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            realm.bindings().load(y, false).unwrap(),
            Access::Value(Value::Number(7.0))
        );
    }
}

/// Count only linking and constructing the object, not the call or declarations.
/// Doubling distinct names must not quadruple the number of charged visits.
#[test]
fn mapped_arguments_growth() {
    let [small, large] = [128, 256].map(|size| {
        let names: Vec<_> = (0..size).map(|i| format!("arg{i:03}")).collect();
        let code = program(&names.iter().map(String::as_str).collect::<Vec<_>>(), true);
        let mut realm = Realm::new(&code);
        let callee = realm.callee;
        // Do not charge a copy of the entire intrinsic graph if only one
        // of these calls crosses a heap capacity boundary.
        ready(
            realm
                .heap
                .reserve(&Local, &mut realm.budget, 3 * size + 6, 10 * size + 12),
        )
        .unwrap();
        let before = realm.budget.used(Resource::Fuel);
        ready(create(
            &mut realm.bindings(),
            &code,
            FUNCTION,
            callee,
            &vec![Value::Null; size],
            true,
        ))
        .unwrap();
        assert_eq!(usize::try_from(realm.env.parameter_count()).unwrap(), size);
        realm.budget.used(Resource::Fuel) - before
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}
