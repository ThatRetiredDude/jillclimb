//! Reflect's object-only, receiver-aware property semantics.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::BuiltinStep::{Error, Return};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_heap::{NamespaceTarget, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, assert_intrinsic_error, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy, Resource};
use jillclimb_reflect_builtin::Resume;
use jillclimb_value::Value;

const TRUE: BuiltinStep = Return(Value::Boolean(true));
const FALSE: BuiltinStep = Return(Value::Boolean(false));
const TYPE_ERROR: BuiltinStep = Error(ErrorKind::Type);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn step(&mut self, method: ReflectMethod, args: &[Value]) -> CallStep<Resume> {
        let call = Call {
            args,
            receiver: Value::Undefined,
            new_target: None,
        };
        ready(jillclimb_reflect_builtin::call(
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

    fn resume(&mut self, resume: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(jillclimb_reflect_builtin::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            resume,
            result,
        ))
        .unwrap()
    }

    // A second copy of the same slots can even share the original payer.
    // A throw must not bypass admission when it skips the remaining work.
    fn reject_substitutions(&mut self, resume: Resume) {
        let mut peer = ready(self.heap.duplicate(&Local, &mut self.budget)).unwrap();
        let spent = self.budget.used(Resource::Fuel);
        let mut other = Budget::new(&Policy::default());
        for result in [Ok(Value::Null), Err(Value::Null)] {
            let wrong = ready(jillclimb_reflect_builtin::resume(
                &Local,
                &mut self.budget,
                &mut peer,
                resume,
                result,
            ));
            assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
            assert_eq!(self.budget.used(Resource::Fuel), spent);
            let wrong = ready(jillclimb_reflect_builtin::resume(
                &Local,
                &mut other,
                &mut self.heap,
                resume,
                result,
            ));
            assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
            assert_eq!(other.used(Resource::Fuel), 0);
        }
    }

    fn finish(&mut self, resume: Resume, result: Result<Value, Value>) -> BuiltinStep {
        let CallStep::Complete(completion) = self.resume(resume, result) else {
            panic!("unexpected invocation after resuming");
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

/// Namespace membership and key lists expose uninitialized names. Reading
/// them throws, while direct and inherited writes always return false.
#[test]
fn live_namespace() {
    let mut realm = Realm::new();
    let ns = ready(realm.heap.create_namespace(&Local, &mut realm.budget, 0)).unwrap();
    ready(realm.heap.reserve(&Local, &mut realm.budget, 5, 1)).unwrap();
    let name = realm
        .heap
        .intern_str(&Local, &mut realm.budget, "x")
        .unwrap();
    let mut batch = realm.heap.batch();
    let cell = batch
        .create_export(&Local, &mut realm.budget, 1, None)
        .unwrap();
    batch.commit();
    realm
        .heap
        .prepend_export(
            &Local,
            &mut realm.budget,
            ns,
            name,
            NamespaceTarget::Cell(cell),
        )
        .unwrap();
    let ns = Value::Object(ns);
    let derived = realm.object(ObjectKind::Ordinary);
    let attrs = realm.object(ObjectKind::Ordinary);
    let key = Value::String(name);
    let missing = realm.string("absent");
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[derived, ns]),
        TRUE
    );
    let Return(keys) = realm.call(ReflectMethod::OwnKeys, &[ns]) else {
        panic!("missing names")
    };
    assert_eq!(
        realm.call(ReflectMethod::Get, &[keys, Value::Number(0.0)]),
        Return(key)
    );
    assert_eq!(realm.call(ReflectMethod::DeleteProperty, &[ns, key]), FALSE);
    let uninitialized = Error(ErrorKind::Reference);
    assert_eq!(
        realm.call(ReflectMethod::GetOwnPropertyDescriptor, &[ns, key]),
        uninitialized
    );
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[ns, key, attrs]),
        uninitialized
    );
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[ns, key, Value::Null]),
        TYPE_ERROR
    );
    for value in [None, Some(Value::Null), Some(Value::Number(42.0))] {
        if let Some(value) = value {
            realm
                .heap
                .edit_export(cell, 1)
                .unwrap()
                .set(&Local, &mut realm.budget, value)
                .unwrap();
            assert_eq!(
                realm.call(ReflectMethod::DefineProperty, &[ns, key, attrs]),
                TRUE
            );
        }
        for target in [ns, derived] {
            assert_eq!(
                realm.call(ReflectMethod::Get, &[target, key]),
                value.map_or(uninitialized, Return)
            );
            assert_eq!(realm.call(ReflectMethod::Has, &[target, key]), TRUE);
            assert_eq!(realm.call(ReflectMethod::Has, &[target, missing]), FALSE);
            for name in [key, missing] {
                assert_eq!(
                    realm.call(ReflectMethod::Set, &[target, name, Value::Null, attrs]),
                    FALSE
                );
            }
        }
    }
}

/// A proxy invariant check must observe a namespace target through an
/// internal descriptor call so its guest errors can propagate.
#[test]
fn wrapped_namespace() {
    let mut realm = Realm::new();
    let target = ready(realm.heap.create_namespace(&Local, &mut realm.budget, 0)).unwrap();
    let Value::Object(handler) = realm.object(ObjectKind::Ordinary) else {
        panic!("missing handler")
    };
    let trap = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let proxy = realm.object(ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots { target, handler }),
    });
    let key = realm.string("x");
    for (name, method) in [
        ("get", ReflectMethod::Get),
        (
            "getOwnPropertyDescriptor",
            ReflectMethod::GetOwnPropertyDescriptor,
        ),
    ] {
        let field = realm.string(name);
        assert_eq!(
            realm.call(
                ReflectMethod::Set,
                &[Value::Object(handler), field, Value::Object(trap)]
            ),
            TRUE
        );
        let CallStep::Call { callee, resume, .. } = realm.step(method, &[proxy, key]) else {
            panic!("missing trap")
        };
        assert_eq!(callee, trap);
        let CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Own(query, object, property),
            resume,
        } = realm.resume(resume, Ok(Value::Undefined))
        else {
            panic!("missing own check")
        };
        assert_eq!(
            realm.heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::GetOwnPropertyDescriptor))
        );
        assert_eq!(object, target);
        assert_eq!(property.value(), key);
        assert!(matches!(
            (method, query),
            (ReflectMethod::Get, OwnQuery::FixedValue)
                | (
                    ReflectMethod::GetOwnPropertyDescriptor,
                    OwnQuery::Attributes
                )
        ));
        realm.reject_substitutions(resume);
        let sentinel = Value::Object(handler);
        assert_eq!(
            realm.finish(resume, Err(sentinel)),
            BuiltinStep::Throw(sentinel)
        );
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
    let step = realm.call(ReflectMethod::DefineProperty, &[array, length, descriptor]);
    assert_intrinsic_error(&realm.heap, step, ErrorKind::Range);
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
        realm.reject_substitutions(resume);
        assert_eq!(realm.finish(resume, Ok(key)), Return(key));
        assert_eq!(realm.finish(resume, Err(key)), BuiltinStep::Throw(key));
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
    assert_eq!(realm.finish(resume, Ok(Value::Boolean(false))), TRUE);
    realm.reject_substitutions(resume);
    assert_eq!(realm.finish(resume, Err(base)), BuiltinStep::Throw(base));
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
        realm.reject_substitutions(resume);
        assert_eq!(realm.finish(resume, Ok(list)), Return(list));
        assert_eq!(realm.finish(resume, Err(list)), BuiltinStep::Throw(list));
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

/// Object keys use the string hint before descriptor getters run.
/// An exotic hook may return a symbol, preserving its identity.
#[test]
fn object_key_before_descriptor() {
    let mut realm = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    let key = realm.object(ObjectKind::Ordinary);
    let attributes = realm.object(ObjectKind::Ordinary);
    let hook = realm.heap.intrinsic(Intrinsic::Number).unwrap();
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    assert_eq!(
        realm.call(ReflectMethod::Set, &[key, symbol, Value::Object(hook)]),
        TRUE
    );
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.step(ReflectMethod::DefineProperty, &[target, key, attributes])
    else {
        panic!("missing key conversion");
    };
    assert_eq!(callee, hook);
    assert_eq!(receiver, key);
    assert_eq!(args.as_ref(), &[realm.string("string")]);
    assert_eq!(realm.finish(resume, Err(key)), BuiltinStep::Throw(key));
    assert_eq!(realm.finish(resume, Ok(key)), TYPE_ERROR);
    // Install an accessor during key conversion.
    let getter = realm.heap.intrinsic(Intrinsic::Boolean).unwrap();
    let descriptor = realm.object(ObjectKind::Ordinary);
    let name = realm.string("value");
    let get = realm.string("get");
    assert_eq!(
        realm.call(
            ReflectMethod::Set,
            &[descriptor, get, Value::Object(getter)]
        ),
        TRUE
    );
    assert_eq!(
        realm.call(
            ReflectMethod::DefineProperty,
            &[attributes, name, descriptor]
        ),
        TRUE
    );
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.resume(resume, Ok(symbol))
    else {
        panic!("missing descriptor getter");
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, attributes);
    assert!(args.as_ref().is_empty());
    assert_eq!(
        realm.finish(resume, Err(attributes)),
        BuiltinStep::Throw(attributes)
    );
    assert_eq!(realm.call(ReflectMethod::Has, &[target, symbol]), FALSE);
    assert_eq!(realm.finish(resume, Ok(key)), TRUE);
    assert_eq!(
        realm.call(ReflectMethod::Get, &[target, symbol]),
        Return(key)
    );
}

/// Setting an inherited data property on an array receiver converts an
/// object-valued length twice, while a read-only target rejects it first.
#[test]
fn assignment_length_receiver() {
    let mut realm = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    let array = realm.object(ObjectKind::Array {
        length: 5,
        writable: true,
    });
    let length = realm.string("length");
    let object = realm.object(ObjectKind::Ordinary);
    let method = realm.string("valueOf");
    let callee = realm.heap.intrinsic(Intrinsic::Number).unwrap();
    assert_eq!(
        realm.call(ReflectMethod::Set, &[object, method, Value::Object(callee)]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::Set, &[target, length, Value::Null]),
        TRUE
    );
    let CallStep::Call { resume, .. } =
        realm.step(ReflectMethod::Set, &[target, length, object, array])
    else {
        panic!("missing first conversion");
    };
    let CallStep::Call { resume, .. } = realm.resume(resume, Ok(Value::Number(1.75))) else {
        panic!("missing second conversion");
    };
    assert_eq!(realm.finish(resume, Ok(Value::Number(1.0))), TRUE);
    assert_eq!(
        realm.call(ReflectMethod::Get, &[array, length]),
        Return(Value::Number(1.0))
    );
    assert_eq!(
        realm.call(ReflectMethod::Get, &[target, length]),
        Return(Value::Null)
    );
    let frozen = realm.object(ObjectKind::Array {
        length: 5,
        writable: false,
    });
    assert_eq!(
        realm.call(ReflectMethod::Set, &[frozen, length, object, array]),
        FALSE
    );
}

/// Reading missing primitive names cannot progressively consume guest
/// storage. No string identity escapes these ordinary property queries.
#[test]
fn missing_primitive_names() {
    let mut realm = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    let sealed = realm.object(ObjectKind::Ordinary);
    assert_eq!(
        realm.call(ReflectMethod::PreventExtensions, &[sealed]),
        TRUE
    );
    let before = (
        realm.heap.slot_count().unwrap(),
        realm.budget.used(Resource::MemoryBytes),
    );
    for i in 0..128 {
        let name = Value::Number(f64::from(i + 345_670));
        let (method, result) = match i % 4 {
            0 => (ReflectMethod::Get, Return(Value::Undefined)),
            1 => (ReflectMethod::Has, FALSE),
            2 => (ReflectMethod::DeleteProperty, TRUE),
            _ => (
                ReflectMethod::GetOwnPropertyDescriptor,
                Return(Value::Undefined),
            ),
        };
        assert_eq!(realm.call(method, &[target, name]), result);
        assert_eq!(
            realm.call(ReflectMethod::Set, &[target, name, Value::Null, sealed]),
            FALSE
        );
        assert_eq!(
            realm.call(ReflectMethod::DefineProperty, &[target, name, Value::Null]),
            TYPE_ERROR
        );
        assert_eq!(
            realm.call(ReflectMethod::DefineProperty, &[sealed, name, target]),
            FALSE
        );
    }
    assert_eq!(
        (
            realm.heap.slot_count().unwrap(),
            realm.budget.used(Resource::MemoryBytes)
        ),
        before
    );
}

/// An uninterned index may still denote a virtual character or create
/// a property on another receiver. Only successful writes publish the key.
#[test]
fn uninterned_indices() {
    let mut realm = Realm::new();
    let Value::String(text) = realm.string(&"a".repeat(1024)) else {
        panic!("missing string")
    };
    let wrapper = realm.object(ObjectKind::String(text));
    let child = realm.object(ObjectKind::Ordinary);
    assert_eq!(
        realm.call(ReflectMethod::SetPrototypeOf, &[child, wrapper]),
        TRUE
    );
    let index = Value::Number(1009.0);
    let character = realm.string("a");
    let before = realm.heap.slot_count().unwrap();
    assert_eq!(
        realm.call(ReflectMethod::Get, &[child, index]),
        Return(character)
    );
    assert_eq!(realm.call(ReflectMethod::Has, &[child, index]), TRUE);
    assert_eq!(
        realm.call(ReflectMethod::DeleteProperty, &[wrapper, index]),
        FALSE
    );
    assert_eq!(
        realm.call(ReflectMethod::DeleteProperty, &[child, index]),
        TRUE
    );
    assert_eq!(
        realm.call(ReflectMethod::Set, &[child, index, Value::Null]),
        FALSE
    );
    assert_eq!(realm.heap.slot_count().unwrap(), before);
    let Return(desc) = realm.call(ReflectMethod::GetOwnPropertyDescriptor, &[wrapper, index])
    else {
        panic!("missing descriptor")
    };
    let value = realm.string("value");
    assert_eq!(
        realm.call(ReflectMethod::Get, &[desc, value]),
        Return(character)
    );
    assert_eq!(
        realm.call(ReflectMethod::PreventExtensions, &[wrapper]),
        TRUE
    );
    let slots = realm.heap.slot_count().unwrap();
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[wrapper, index, desc]),
        TRUE
    );
    assert_eq!(realm.heap.slot_count().unwrap(), slots);
    let key = Value::Number(345_678.0);
    assert_eq!(
        realm.call(ReflectMethod::Set, &[wrapper, key, Value::Null, child]),
        TRUE
    );
    assert_eq!(realm.call(ReflectMethod::Has, &[wrapper, key]), FALSE);
    assert_eq!(
        realm.call(ReflectMethod::Get, &[child, key]),
        Return(Value::Null)
    );
}

/// A throwing descriptor getter leaves the primitive spelling unallocated.
/// A nested write of the same name must be observed by the outer definition.
#[test]
fn deferred_definition() {
    let mut r = Realm::new();
    let target = r.object(ObjectKind::Ordinary);
    let attrs = r.object(ObjectKind::Ordinary);
    let accessor = r.object(ObjectKind::Ordinary);
    let value = r.string("value");
    let get = r.string("get");
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Number).unwrap());
    assert_eq!(r.call(ReflectMethod::Set, &[accessor, get, getter]), TRUE);
    assert_eq!(
        r.call(ReflectMethod::DefineProperty, &[attrs, value, accessor]),
        TRUE
    );
    let key = Value::Number(347_219.0);
    let args = [target, key, attrs];
    let before = r.heap.slot_count().unwrap();
    let CallStep::Call { resume, .. } = r.step(ReflectMethod::DefineProperty, &args) else {
        panic!("expected a descriptor getter")
    };
    assert_eq!(r.heap.slot_count().unwrap(), before);
    assert_eq!(r.finish(resume, Err(getter)), BuiltinStep::Throw(getter));
    assert_eq!(r.heap.slot_count().unwrap(), before);
    let CallStep::Call { resume, .. } = r.step(ReflectMethod::DefineProperty, &args) else {
        panic!("expected a descriptor getter")
    };
    assert_eq!(
        r.call(ReflectMethod::Set, &[target, key, Value::Null]),
        TRUE
    );
    assert_eq!(r.call(ReflectMethod::PreventExtensions, &[target]), TRUE);
    let slots = r.heap.slot_count().unwrap();
    r.reject_substitutions(resume);
    assert_eq!(r.finish(resume, Ok(getter)), TRUE);
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    assert_eq!(r.call(ReflectMethod::Get, &[target, key]), Return(getter));
}

// Equal target and receiver ordinals cannot redirect a suspended write.
#[test]
fn key_conversion_keeps_its_receiver() {
    let setup = || {
        let mut realm = Realm::new();
        let target = realm.object(ObjectKind::Ordinary);
        let receiver = realm.object(ObjectKind::Ordinary);
        let key = realm.object(ObjectKind::Ordinary);
        let hook = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
        let method = realm.string("toString");
        assert_eq!(realm.call(ReflectMethod::Set, &[key, method, hook]), TRUE);
        let args = [target, key, Value::Boolean(true), receiver];
        let CallStep::Call { resume, .. } = realm.step(ReflectMethod::Set, &args) else {
            panic!()
        };
        (realm, args, resume)
    };
    let (mut a, args, first) = setup();
    let (mut b, peer, second) = setup();
    assert_eq!(args, peer);
    let name = Value::Number(1.0);
    let fuel = b.budget.used(Resource::Fuel);
    let wrong = ready(jillclimb_reflect_builtin::resume(
        &Local,
        &mut b.budget,
        &mut b.heap,
        first,
        Ok(name),
    ));
    let spent = b.budget.used(Resource::Fuel);
    assert_eq!(b.call(ReflectMethod::Has, &[peer[3], name]), FALSE);
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(spent, fuel);
    for (r, resume) in [(&mut a, first), (&mut b, second)] {
        assert_eq!(r.finish(resume, Ok(name)), TRUE);
        assert_eq!(r.call(ReflectMethod::Get, &[args[3], name]), TRUE);
        assert_eq!(r.call(ReflectMethod::Has, &[args[0], name]), FALSE);
    }
}

/// Reflect admits a throwing proxy reply on the original heap before charging it.
#[test]
fn proxy_reply_keeps_its_heap() {
    let mut realm = Realm::new();
    let mut peer = Realm::new();
    let Value::Object(target) = realm.object(ObjectKind::Ordinary) else {
        panic!("missing target")
    };
    let proxy = realm.object(ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target,
            handler: target,
        }),
    });
    let key = realm.string("x");
    let CallStep::Call { resume, .. } = realm.step(ReflectMethod::Has, &[proxy, key]) else {
        panic!("missing proxy forward")
    };
    let spent = peer.budget.used(Resource::Fuel);
    let wrong = ready(jillclimb_reflect_builtin::resume(
        &Local,
        &mut peer.budget,
        &mut peer.heap,
        resume,
        Err(Value::Null),
    ));
    assert!(
        matches!(wrong, Err(jillclimb_policy::Fault::InvalidState)),
        "{wrong:?}"
    );
    assert_eq!(peer.budget.used(Resource::Fuel), spent);
    assert_eq!(
        realm.finish(resume, Err(Value::Null)),
        BuiltinStep::Throw(Value::Null)
    );
}

/// A peer with an empty target cannot hide a property frozen during the trap.
#[test]
fn proxy_descriptor_keeps_its_live_target() {
    let mut realm = Realm::new();
    let mut peer = Realm::new();
    let target = realm.object(ObjectKind::Ordinary);
    assert_eq!(peer.object(ObjectKind::Ordinary), target);
    let key = realm.string("x");
    assert_eq!(peer.string("x"), key);
    let handler = realm.object(ObjectKind::Ordinary);
    let trap = realm.string("getOwnPropertyDescriptor");
    let callee = Value::Object(realm.heap.intrinsic(Intrinsic::Number).unwrap());
    assert_eq!(
        realm.call(ReflectMethod::Set, &[handler, trap, callee]),
        TRUE
    );
    let (Value::Object(object), Value::Object(handler)) = (target, handler) else {
        panic!("missing object")
    };
    let proxy = realm.object(ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target: object,
            handler,
        }),
    });
    let CallStep::Call { resume, .. } =
        realm.step(ReflectMethod::GetOwnPropertyDescriptor, &[proxy, key])
    else {
        panic!("missing descriptor trap")
    };
    let frozen = realm.object(ObjectKind::Ordinary);
    assert_eq!(
        realm.call(ReflectMethod::DefineProperty, &[target, key, frozen]),
        TRUE
    );
    let spent = peer.budget.used(Resource::Fuel);
    for reply in [Ok(Value::Undefined), Err(Value::Null)] {
        let wrong = ready(jillclimb_reflect_builtin::resume(
            &Local,
            &mut peer.budget,
            &mut peer.heap,
            resume,
            reply,
        ));
        assert!(
            matches!(wrong, Err(jillclimb_policy::Fault::InvalidState)),
            "{wrong:?}"
        );
        assert_eq!(peer.budget.used(Resource::Fuel), spent);
    }
    assert!(matches!(
        realm.finish(resume, Ok(Value::Undefined)),
        BuiltinStep::Throw(Value::Object(_))
    ));
}
