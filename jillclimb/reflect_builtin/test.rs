//! Reflect's object-only, receiver-aware property semantics.
#![cfg(test)]
#![forbid(unsafe_code)]

use call::BuiltinStep::{Error, Return};
use call::{BuiltinStep, Call, CallStep, ErrorKind, Source};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, ReflectMethod, WellKnownSymbol};
use policy::{Budget, Policy};
use reflect_builtin::Resume;
use value::Value;

const TRUE: BuiltinStep = Return(Value::Boolean(true));
const FALSE: BuiltinStep = Return(Value::Boolean(false));
const TYPE_ERROR: BuiltinStep = Error(ErrorKind::Type);

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn step(&mut self, method: ReflectMethod, args: &[Value]) -> CallStep<Resume> {
        let call = Call {
            args,
            receiver: Value::Undefined,
            new_target: None,
        };
        ready(reflect_builtin::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn call(&mut self, method: ReflectMethod, args: &[Value]) -> BuiltinStep {
        let CallStep::Complete(completion) = self.step(method, args) else {
            panic!("unexpected invocation");
        };
        completion
    }

    fn object(&mut self, kind: ObjectKind) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        Value::Object(
            self.heap
                .create_object(&Local, &mut self.budget, kind, None)
                .unwrap(),
        )
    }

    fn string(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }
}

/// Lookup starts at the target, while writable data is stored on the
/// receiver. An explicit undefined receiver differs from an omitted one.
#[test]
fn separate_receiver() {
    let mut realm = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    let receiver = realm.object(ObjectKind::Ordinary);
    let key = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[receiver, target]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::Set, &[target, key, Value::Null]),
        TRUE
    );
    assert_eq!(realm.call(ReflectMethod::Has, &[receiver, key]), TRUE);
    assert_eq!(
        realm.call(ReflectMethod::GetOwnPropertyDescriptor, &[receiver, key]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(
            ReflectMethod::Set,
            &[target, key, Value::Number(1.0), Value::Undefined]
        ),
        FALSE
    );
    assert_eq!(
        realm.call(
            ReflectMethod::Set,
            &[target, key, Value::Number(2.0), receiver]
        ),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::Get, &[target, key, receiver]),
        Return(Value::Null)
    );
    assert_eq!(
        realm.call(ReflectMethod::Get, &[receiver, key]),
        Return(Value::Number(2.0))
    );
    assert_eq!(
        realm.call(ReflectMethod::DeleteProperty, &[receiver, key]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::Get, &[receiver, key]),
        Return(Value::Null)
    );
}

/// A rejected mutation returns false. Invalid descriptors and invalid
/// array lengths still produce guest `TypeError` and `RangeError`.
#[test]
fn descriptor_and_length_failures() {
    let mut realm = Realm::new();
    let array = realm.object(ObjectKind::Array {
        length: 0,
        writable: true,
    });
    let descriptor = realm.object(ObjectKind::Ordinary);
    let index = Value::Number(-0.0);
    let length = realm.string("length");
    let value = realm.string("value");
    assert_eq!(
        realm.call(ReflectMethod::Set, &[descriptor, value, Value::Number(1.5)]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[array, length, descriptor]),
        Error(ErrorKind::Range)
    );
    assert_eq!(
        realm.call(ReflectMethod::Get, &[array, length]),
        Return(Value::Number(0.0))
    );
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[array, index, descriptor]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::DeleteProperty, &[array, index]),
        FALSE
    );
    assert_eq!(
        realm.call(ReflectMethod::Set, &[array, index, Value::Null]),
        FALSE
    );
    let Return(Value::Object(copy)) =
        realm.call(ReflectMethod::GetOwnPropertyDescriptor, &[array, index])
    else {
        panic!("expected own descriptor");
    };
    assert_eq!(
        realm.call(ReflectMethod::Get, &[Value::Object(copy), value]),
        Return(Value::Number(1.5))
    );
    let getter = realm.string("get");
    assert_eq!(
        realm.call(ReflectMethod::Set, &[descriptor, getter, Value::Undefined]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[array, index, descriptor]),
        TYPE_ERROR
    );
}

/// Reflect rejects primitive targets before key conversion and preserves
/// prototype invariants on cycles and non-extensible objects.
#[test]
fn prototypes_and_target_checks() {
    let mut realm = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    assert_eq!(
        realm.call(ReflectMethod::Get, &[Value::Null, target]),
        TYPE_ERROR
    );
    assert_eq!(
        realm.call(ReflectMethod::GetPrototypeOf, &[target]),
        Return(Value::Null)
    );
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[target, Value::Undefined]),
        TYPE_ERROR
    );
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[target, target]),
        FALSE
    );
    assert_eq!(realm.call(ReflectMethod::IsExtensible, &[target]), TRUE);
    assert_eq!(
        realm.call(ReflectMethod::PreventExtensions, &[target]),
        TRUE
    );
    assert_eq!(realm.call(ReflectMethod::IsExtensible, &[target]), FALSE);
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[target, Value::Null]),
        TRUE
    );
    let other = realm.object(ObjectKind::Ordinary);
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[target, other]),
        FALSE
    );
    assert_eq!(
        realm.call(ReflectMethod::Apply, &[target, Value::Null, other]),
        TYPE_ERROR
    );
    let function = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    assert_eq!(
        realm.call(
            ReflectMethod::Construct,
            &[function, other, Value::Undefined]
        ),
        TYPE_ERROR
    );
}

/// Inherited accessors run with the explicit receiver, even undefined.
/// A setter ignores a return of false but propagates a thrown value.
#[test]
fn inherited_accessors() {
    let mut realm = Realm::new();
    let function = realm.heap.intrinsic(Intrinsic::Number).unwrap();
    let descriptor = realm.object(ObjectKind::Ordinary);
    let base = realm.object(ObjectKind::Ordinary);
    let child = realm.object(ObjectKind::Ordinary);
    let key = realm.string("x");
    for field in ["get", "set"] {
        let name = realm.string(field);
        assert_eq!(
            realm.call(
                ReflectMethod::Set,
                &[descriptor, name, Value::Object(function)]
            ),
            TRUE
        );
    }
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[base, key, descriptor]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[child, base]),
        TRUE
    );
    let params = [child, key, Value::Undefined];
    for (args, expected) in [(&params[..2], child), (&params[..], Value::Undefined)] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = realm.step(ReflectMethod::Get, args)
        else {
            panic!("missing getter");
        };
        assert_eq!(callee, function);
        assert_eq!(receiver, expected);
        assert!(args.as_ref().is_empty());
        assert_eq!(resume.finish(Ok(key)), Return(key));
        assert_eq!(resume.finish(Err(key)), BuiltinStep::Throw(key));
    }
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.step(ReflectMethod::Set, &[child, key, base, Value::Null])
    else {
        panic!("missing setter");
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Null);
    assert_eq!(args.as_ref(), &[base]);
    assert_eq!(resume.finish(Ok(Value::Boolean(false))), TRUE);
    assert_eq!(resume.finish(Err(base)), BuiltinStep::Throw(base));
}

/// Invocation forwards the original argument source and new target to the
/// VM. Primitive sources and non-constructible built-ins are rejected.
#[test]
fn invocation() {
    let mut realm = Realm::new();
    let function = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let other = realm.heap.intrinsic(Intrinsic::Boolean).unwrap();
    let target = Value::Object(function);
    let list = realm.object(ObjectKind::Ordinary);
    let bad = Value::Object(realm.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap());
    assert_eq!(
        realm.call(ReflectMethod::Construct, &[target, list, bad]),
        TYPE_ERROR
    );
    assert_eq!(
        realm.call(ReflectMethod::Construct, &[bad, list]),
        TYPE_ERROR
    );
    assert_eq!(
        realm.call(ReflectMethod::Apply, &[target, list, Value::Null]),
        TYPE_ERROR
    );
    let apply = [target, Value::Null, list];
    let construct = [target, list, Value::Object(other)];
    for (method, params, this, expected) in [
        (ReflectMethod::Apply, &apply[..], Value::Null, None),
        (
            ReflectMethod::Construct,
            &construct[..2],
            Value::Undefined,
            Some(function),
        ),
        (
            ReflectMethod::Construct,
            &construct[..],
            Value::Undefined,
            Some(other),
        ),
    ] {
        let CallStep::Forward {
            callee,
            receiver,
            new_target,
            args: Source::ArrayLike(source),
            resume,
        } = realm.step(method, params)
        else {
            panic!("missing forwarding request");
        };
        assert_eq!(callee, function);
        assert_eq!(receiver, this);
        assert_eq!(new_target, expected);
        assert_eq!(Value::Object(source), list);
        assert_eq!(resume.finish(Ok(list)), Return(list));
        assert_eq!(resume.finish(Err(list)), BuiltinStep::Throw(list));
    }
}

/// Own keys include non-enumerable names and symbols. Array indices precede
/// the length property and sort numerically before other string keys.
#[test]
fn ordered_keys() {
    let mut realm = Realm::new();
    let array = realm.object(ObjectKind::Array {
        length: 0,
        writable: true,
    });
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let ten = realm.string("10");
    let two = realm.string("2");
    let padded = realm.string("02");
    let length = realm.string("length");
    for key in [symbol, ten, padded, two] {
        assert_eq!(
            realm.call(ReflectMethod::Set, &[array, key, Value::Null]),
            TRUE
        );
    }
    assert_eq!(realm.call(ReflectMethod::OwnKeys, &[padded]), TYPE_ERROR);
    let Return(keys) = realm.call(ReflectMethod::OwnKeys, &[array]) else {
        panic!("missing keys");
    };
    assert_eq!(
        realm.call(ReflectMethod::Get, &[keys, length]),
        Return(Value::Number(5.0))
    );
    for (index, expected) in [two, ten, length, padded, symbol].into_iter().enumerate() {
        let key = realm.string(&index.to_string());
        assert_eq!(
            realm.call(ReflectMethod::Get, &[keys, key]),
            Return(expected)
        );
    }
}
