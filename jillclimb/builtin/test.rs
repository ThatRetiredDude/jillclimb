//! Invocation through real native objects installed in a fresh realm.
#![cfg(test)]
#![forbid(unsafe_code)]

use bootstrap::initialize;
use builtin::dispatch;
use call::{BuiltinStep, Call, ErrorKind};
use heap::ObjectKind;
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Builtin, Intrinsic};
use policy::{Budget, Fault, Policy};
use property::{Kind, Partial};
use value::{ObjectId, PropertyKey, Value};

/// Replacing the property and renaming a function cannot change its internal operation.
#[test]
fn captured_json_function() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 4, 32)).unwrap();
    let namespace = heap.intrinsic(Intrinsic::Json).unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "parse").unwrap());
    let Kind::Data {
        value: Value::Object(function),
        ..
    } = heap
        .own(&Local, &mut budget, namespace, key)
        .unwrap()
        .unwrap()
        .kind
    else {
        panic!("missing parse function")
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            namespace,
            key,
            Partial::value(Value::Undefined)
        )
        .unwrap()
    );
    let name = PropertyKey::String(heap.intern_str(&Local, &mut budget, "name").unwrap());
    let other = Value::String(heap.intern_str(&Local, &mut budget, "random").unwrap());
    assert!(
        heap.define(&Local, &mut budget, function, name, Partial::value(other))
            .unwrap()
    );
    let ObjectKind::Builtin(builtin) = heap.kind(function).unwrap() else {
        panic!("lost internal slot")
    };
    let text = Value::String(heap.intern_str(&Local, &mut budget, "[-1,true]").unwrap());
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[text],
    };
    let BuiltinStep::Return(Value::Object(id)) =
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)).unwrap()
    else {
        panic!("parse did not return an object")
    };
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    assert_eq!(
        heap.prototype(id).unwrap(),
        Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let construct = Call {
        new_target: Some(function),
        ..call
    };
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, construct)).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A species getter returns the actual receiver even when it is a primitive.
#[test]
fn species_receiver() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Boolean(false),
        new_target: None,
        args: &[],
    };
    let builtin = Builtin::Array(ArrayMethod::Species);
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)).unwrap(),
        BuiltinStep::Return(call.receiver)
    );
}

/// Invalid handles must fail even when an operation ignores an extra argument.
#[test]
fn invalid_argument() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[Value::Object(ObjectId::new(u32::MAX))],
    };
    let builtin = Builtin::Array(ArrayMethod::Species);
    assert!(matches!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)),
        Err(Fault::InvalidState)
    ));
}
