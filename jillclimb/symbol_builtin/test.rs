//! Symbol identity, description, receiver branding and atomic creation.
#![cfg(test)]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::SymbolMethod;
use policy::{Budget, Fault, Limit, Policy, Resource};
use symbol_builtin::call;
use value::{SymbolId, Value};

struct Fixture {
    heap: Heap<Local>,
    budget: Budget,
}

impl Fixture {
    fn new() -> Self {
        Self {
            heap: Heap::new(),
            budget: Budget::new(&Policy::default()),
        }
    }

    fn invoke(&mut self, method: SymbolMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        let invocation = Call {
            receiver,
            new_target: None,
            args,
        };
        ready(call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            invocation,
        ))
        .unwrap()
    }

    fn symbol(&mut self, method: SymbolMethod, args: &[Value]) -> SymbolId {
        let BuiltinStep::Return(Value::Symbol(id)) = self.invoke(method, Value::Undefined, args)
        else {
            panic!("expected a symbol");
        };
        id
    }
}

/// Ordinary symbols are unique. Registered symbols use an interned key and
/// retain unpaired UTF-16 surrogates when converted to descriptive text.
#[test]
fn identity_and_descriptions() {
    let mut f = Fixture::new();
    ready(f.heap.reserve(&Local, &mut f.budget, 1, 1)).unwrap();
    let text = f.heap.intern(&Local, &mut f.budget, &[0xd800]).unwrap();
    let key = [Value::String(text)];
    let first = f.symbol(SymbolMethod::Constructor, &key);
    let second = f.symbol(SymbolMethod::Constructor, &key);
    let registered = f.symbol(SymbolMethod::For, &key);
    assert_ne!(first, second);
    assert_ne!(first, registered);
    assert_eq!(f.symbol(SymbolMethod::For, &key), registered);
    for (symbol, expected) in [(first, Value::Undefined), (registered, key[0])] {
        assert_eq!(
            f.invoke(SymbolMethod::KeyFor, Value::Null, &[Value::Symbol(symbol)]),
            BuiltinStep::Return(expected)
        );
        assert_eq!(
            f.invoke(SymbolMethod::Description, Value::Symbol(symbol), &[]),
            BuiltinStep::Return(key[0])
        );
    }
    let BuiltinStep::Return(Value::String(result)) =
        f.invoke(SymbolMethod::ToString, Value::Symbol(first), &[])
    else {
        panic!("expected descriptive text");
    };
    assert_eq!(
        f.heap.string(result).unwrap(),
        [83, 121, 109, 98, 111, 108, 40, 0xd800, 41]
    );
}

/// The Symbol constructor treats undefined as absence. The registry instead
/// converts it to a string. An empty string is a present description.
#[test]
fn absent_description() {
    let mut f = Fixture::new();
    let plain = f.symbol(SymbolMethod::Constructor, &[]);
    let registered = f.symbol(SymbolMethod::For, &[]);
    let description = f.heap.symbol(registered).unwrap().unwrap();
    assert_eq!(
        f.heap.string(description).unwrap(),
        b"undefined".map(u16::from)
    );
    assert_eq!(
        f.invoke(SymbolMethod::Description, Value::Symbol(plain), &[]),
        BuiltinStep::Return(Value::Undefined)
    );
    ready(f.heap.reserve(&Local, &mut f.budget, 1, 0)).unwrap();
    let empty = f.heap.intern(&Local, &mut f.budget, &[]).unwrap();
    let named = f.symbol(SymbolMethod::Constructor, &[Value::String(empty)]);
    assert_eq!(f.heap.symbol(named).unwrap(), Some(empty));
    let text = ready(symbol_builtin::descriptive_string(
        &Local,
        &mut f.budget,
        &mut f.heap,
        plain,
    ))
    .unwrap();
    assert_eq!(f.heap.string(text).unwrap(), b"Symbol()".map(u16::from));
}

/// Prototype methods unbox a symbol wrapper but keyFor does not.
/// Construction fails before coercion can consult an object argument.
#[test]
fn receiver_brand() {
    let mut f = Fixture::new();
    let id = f.symbol(SymbolMethod::Constructor, &[]);
    ready(f.heap.reserve(&Local, &mut f.budget, 2, 0)).unwrap();
    let wrapper = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Symbol(id), None)
        .unwrap();
    let ordinary = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, Some(wrapper))
        .unwrap();
    let error = BuiltinStep::Error(ErrorKind::Type);
    for method in [SymbolMethod::ValueOf, SymbolMethod::ToPrimitive] {
        assert_eq!(
            f.invoke(method, Value::Object(wrapper), &[]),
            BuiltinStep::Return(Value::Symbol(id))
        );
        assert_eq!(f.invoke(method, Value::Object(ordinary), &[]), error);
    }
    assert_eq!(
        f.invoke(
            SymbolMethod::KeyFor,
            Value::Undefined,
            &[Value::Object(wrapper)]
        ),
        error
    );
    for method in [SymbolMethod::Constructor, SymbolMethod::For] {
        assert_eq!(f.invoke(method, Value::Null, &[Value::Symbol(id)]), error);
    }
    let construction = Call {
        receiver: Value::Undefined,
        new_target: Some(ordinary),
        args: &[Value::Object(ordinary)],
    };
    assert_eq!(
        ready(call(
            &Local,
            &mut f.budget,
            &mut f.heap,
            SymbolMethod::Constructor,
            construction
        ))
        .unwrap(),
        error
    );
}

/// Even failure after interning a new description leaves neither string
/// nor symbol published. The fuel error escapes guest exception handling.
#[test]
fn registration_rolls_back_on_exhaustion() {
    let mut policy = Policy::permissive();
    let mut f = Fixture::new();
    let args = [Value::Boolean(true)];
    f.symbol(SymbolMethod::For, &args);
    for fuel in 0..f.budget.used(Resource::Fuel) {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let invocation = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &args,
        };
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            SymbolMethod::For,
            invocation,
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        assert_eq!(budget.used(Resource::HostOperations), 0);
        let mut inspection = Budget::new(&Policy::permissive());
        assert!(
            heap.find(&Local, &mut inspection, &b"true".map(u16::from))
                .unwrap()
                .is_none()
        );
    }
}

/// A registry hit consumes no new storage, even if coercion is needed
/// and the first registration filled the heap.
#[test]
fn repeat_registration() {
    let mut f = Fixture::new();
    let first = f.symbol(SymbolMethod::For, &[Value::Boolean(true)]);
    let bytes = f.budget.used(Resource::MemoryBytes);
    let key = f.heap.symbol_key(first).unwrap().unwrap();
    for arg in [Value::String(key), Value::Boolean(true)] {
        assert_eq!(f.symbol(SymbolMethod::For, &[arg]), first);
        assert_eq!(f.budget.used(Resource::MemoryBytes), bytes);
    }
}
