//! Symbol identity, description, receiver branding and atomic creation.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, SymbolMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, SymbolId, Value};

struct Fixture {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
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
        let CallStep::Complete(result) = ready(jillclimb_symbol_builtin::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            invocation,
        ))
        .unwrap() else {
            panic!("unexpected callback")
        };
        result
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
    let text = ready(jillclimb_symbol_builtin::descriptive_string(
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
        .create_wrapper(
            &Local,
            &mut f.budget,
            jillclimb_heap::WrapperData::Symbol(id),
            None,
        )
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
    let outcome = ready(jillclimb_symbol_builtin::begin(
        &Local,
        &mut f.budget,
        &mut f.heap,
        SymbolMethod::Constructor,
        construction,
    ))
    .unwrap();
    assert!(matches!(outcome, CallStep::Complete(step) if step == error));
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
        let result = ready(jillclimb_symbol_builtin::begin(
            &Local,
            &mut budget,
            &mut heap,
            SymbolMethod::For,
            invocation,
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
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

/// Undefined returned by an object denotes a present description. A
/// registry lookup must observe registrations made by the coercion hook.
#[test]
fn observable_description() {
    let mut f = Fixture::new();
    f.heap = ready(jillclimb_bootstrap::initialize(&Local, &mut f.budget)).unwrap();
    let keyword = f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let function = f.heap.intrinsic(Intrinsic::String).unwrap();
    ready(f.heap.reserve(&Local, &mut f.budget, 2, 0)).unwrap();
    let object = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(
        f.heap
            .define(
                &Local,
                &mut f.budget,
                object,
                PropertyKey::Symbol(keyword),
                Descriptor::data(Value::Object(function)).into()
            )
            .unwrap()
    );
    let call = Call {
        args: &[Value::Object(object)],
        new_target: None,
        receiver: Value::Null,
    };
    for method in [SymbolMethod::Constructor, SymbolMethod::For] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = ready(jillclimb_symbol_builtin::begin(
            &Local,
            &mut f.budget,
            &mut f.heap,
            method,
            call,
        ))
        .unwrap()
        else {
            panic!("missing conversion");
        };
        assert_eq!(callee, function);
        assert_eq!(receiver, Value::Object(object));
        let [Value::String(hint)] = args.as_ref() else {
            panic!("missing hint");
        };
        assert_eq!(f.heap.string(*hint).unwrap(), b"string".map(u16::from));
        for (result, expected) in [
            (Err(receiver), BuiltinStep::Throw(receiver)),
            (Ok(receiver), BuiltinStep::Error(ErrorKind::Type)),
            (
                Ok(Value::Symbol(keyword)),
                BuiltinStep::Error(ErrorKind::Type),
            ),
        ] {
            let CallStep::Complete(outcome) = ready(jillclimb_symbol_builtin::resume(
                &Local,
                &mut f.budget,
                &mut f.heap,
                resume,
                result,
            ))
            .unwrap() else {
                panic!("expected abrupt completion");
            };
            assert_eq!(outcome, expected);
        }
        let registered = if method == SymbolMethod::For {
            Some(f.symbol(SymbolMethod::For, &[]))
        } else {
            None
        };
        let step = ready(jillclimb_symbol_builtin::resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            resume,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let CallStep::Complete(BuiltinStep::Return(Value::Symbol(id))) = step else {
            panic!("missing symbol");
        };
        let text = f.heap.symbol(id).unwrap().unwrap();
        assert_eq!(f.heap.string(text).unwrap(), b"undefined".map(u16::from));
        if let Some(previous) = registered {
            assert_eq!(id, previous);
        } else {
            assert!(f.heap.symbol_key(id).unwrap().is_none());
        }
    }
}
