#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Function, FunctionId, FunctionKind, Register, Target};
use environment::{EnvironmentId, Environments};
use functions::{Closure, Invocation, rest};
use heap::{Heap, ObjectKind};
use host::{Local, run};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Policy};
use programs::CodeId;
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

const FUNCTION: Function = Function {
    kind: FunctionKind::Normal,
    strict: false,
    entry: Target(3),
    registers: 2,
    length: 1,
    name: None,
    source_start: 0,
    source_end: 0,
};

const CLOSURE: Closure = Closure {
    code: CodeId(5),
    function: FunctionId(2),
    environment: EnvironmentId::GLOBAL,
};

fn setup() -> (Heap<Local>, Budget) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 5;
    run(heap.reserve(&Local, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    for intrinsic in [
        Intrinsic::ObjectPrototype,
        Intrinsic::FunctionPrototype,
        Intrinsic::NumberPrototype,
        Intrinsic::ArrayPrototype,
        Intrinsic::Global,
    ] {
        let object = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(intrinsic, object).unwrap();
    }
    (heap, budget)
}

fn get(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, key: &str) -> Option<Descriptor> {
    let units: Vec<_> = key.encode_utf16().collect();
    let id = heap.find(&Local, budget, &units).unwrap()?;
    heap.own(&Local, budget, object, PropertyKey::String(id))
        .unwrap()
}

fn data(
    heap: &Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    key: &str,
    writable: bool,
    configurable: bool,
) -> Value {
    let descriptor = get(heap, budget, object, key).unwrap();
    let Kind::Data {
        value,
        writable: can_write,
    } = descriptor.kind
    else {
        panic!("expected data descriptor")
    };
    assert!(!descriptor.enumerable);
    assert_eq!(can_write, writable);
    assert_eq!(descriptor.configurable, configurable);
    value
}

fn call(callee: ObjectId, receiver: Value) -> Invocation {
    Invocation {
        callee,
        receiver,
        new_target: None,
        destination: Some(Register(4)),
    }
}

/// Ordinary constructors carry a fresh prototype with a backlink. Construct
/// returns the new instance for a primitive result, but preserves object results.
#[test]
fn constructor_objects() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::new();
    let f = run(CLOSURE.create(&Local, &mut budget, &mut heap, FUNCTION, None)).unwrap();
    assert_eq!(
        data(&heap, &mut budget, f, "length", false, true),
        Value::Number(1.0)
    );
    let Value::String(name) = data(&heap, &mut budget, f, "name", false, true) else {
        panic!()
    };
    assert!(heap.string(name).unwrap().is_empty());
    let Value::Object(proto) = data(&heap, &mut budget, f, "prototype", true, false) else {
        panic!()
    };
    assert_eq!(
        data(&heap, &mut budget, proto, "constructor", true, true),
        Value::Object(f)
    );
    let invocation = Invocation {
        new_target: Some(f),
        ..call(f, Value::Null)
    };
    let cursor = run(CLOSURE.enter(
        &Local,
        &mut budget,
        &mut heap,
        &mut scopes,
        FUNCTION,
        invocation,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(cursor.pc, FUNCTION.entry);
    let Value::Object(instance) = cursor.returned(Value::Number(7.0)) else {
        panic!()
    };
    assert_eq!(cursor.returned(Value::Object(f)), Value::Object(f));
    assert_eq!(heap.prototype(instance).unwrap(), Some(proto));
    let binding = scopes
        .this(&Local, &mut budget, cursor.base)
        .unwrap()
        .unwrap();
    assert_eq!(binding.new_target, Some(f));
    assert_eq!(binding.this, Value::Object(instance));
    let arrow = Closure {
        environment: cursor.base,
        function: FunctionId(3),
        ..CLOSURE
    };
    let meta = Function {
        kind: FunctionKind::Arrow,
        ..FUNCTION
    };
    let g = run(arrow.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
    assert!(get(&heap, &mut budget, g, "prototype").is_none());
    let lexical = run(arrow.enter(
        &Local,
        &mut budget,
        &mut heap,
        &mut scopes,
        meta,
        call(g, Value::Null),
    ))
    .unwrap()
    .unwrap();
    let inherited = scopes
        .this(&Local, &mut budget, lexical.base)
        .unwrap()
        .unwrap();
    assert_eq!(inherited.this, binding.this);
    assert_eq!(inherited.new_target, binding.new_target);
    assert_eq!(lexical.returned(Value::Null), Value::Null);
    let invalid = Invocation {
        new_target: Some(g),
        ..call(g, Value::Null)
    };
    assert!(
        run(arrow.enter(&Local, &mut budget, &mut heap, &mut scopes, meta, invalid))
            .unwrap()
            .is_none()
    );
}

/// Sloppy methods use the realm global for nullish receivers and box
/// primitives. Strict functions retain exactly the supplied receiver.
#[test]
fn receivers() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::new();
    for strict in [true, false] {
        let meta = Function {
            kind: FunctionKind::Method,
            strict,
            ..FUNCTION
        };
        let f = run(CLOSURE.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
        for receiver in [Value::Number(5.0), Value::Null, Value::Undefined] {
            let cursor = run(CLOSURE.enter(
                &Local,
                &mut budget,
                &mut heap,
                &mut scopes,
                meta,
                call(f, receiver),
            ))
            .unwrap()
            .unwrap();
            let binding = scopes
                .this(&Local, &mut budget, cursor.base)
                .unwrap()
                .unwrap();
            if strict {
                assert_eq!(binding.this, receiver);
            } else if let Value::Number(number) = receiver {
                let Value::Object(object) = binding.this else {
                    panic!()
                };
                assert_eq!(heap.kind(object).unwrap(), ObjectKind::Number(number));
            } else {
                assert_eq!(
                    binding.this,
                    Value::Object(heap.intrinsic(Intrinsic::Global).unwrap())
                );
            }
        }
    }
}

/// Rest creates own indexed data properties even for explicit undefined.
/// A start beyond the actual arguments creates a fresh empty array.
#[test]
fn rest_array() {
    let (mut heap, mut budget) = setup();
    let args = [Value::Number(1.0), Value::Undefined, Value::Null];
    let array = run(rest(&Local, &mut budget, &mut heap, &args, 1)).unwrap();
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    let descriptor = get(&heap, &mut budget, array, "0").unwrap();
    assert!(descriptor.enumerable && descriptor.configurable);
    assert!(matches!(
        descriptor.kind,
        Kind::Data {
            value: Value::Undefined,
            writable: true
        }
    ));
    let empty = run(rest(&Local, &mut budget, &mut heap, &args, u32::MAX)).unwrap();
    assert_ne!(array, empty);
    assert_eq!(
        heap.kind(empty).unwrap(),
        ObjectKind::Array {
            length: 0,
            writable: true
        }
    );
}
