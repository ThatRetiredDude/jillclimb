#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;
use std::task::{Context, Waker};

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_instanceof::Resume;
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 24, 0)).unwrap();
        Self { heap, budget }
    }

    fn obj(&mut self, kind: ObjectKind, proto: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, proto)
            .unwrap()
    }

    fn intrinsic(&self, id: Intrinsic) -> ObjectId {
        self.heap.intrinsic(id).unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, kind: Kind) {
        let data = Descriptor {
            kind,
            configurable: true,
            enumerable: false,
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, data.into())
                .unwrap()
        );
    }

    fn op(&mut self, value: Value, constructor: Value) -> CallStep<Resume> {
        ready(jillclimb_instanceof::operator(
            &Local,
            &mut self.budget,
            &self.heap,
            value,
            constructor,
        ))
        .unwrap()
    }

    fn ordinary(&mut self, constructor: Value, value: Value) -> CallStep<Resume> {
        ready(jillclimb_instanceof::ordinary(
            &Local,
            &mut self.budget,
            &self.heap,
            constructor,
            value,
        ))
        .unwrap()
    }

    fn resume(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(jillclimb_instanceof::resume(
            &Local,
            &mut self.budget,
            &self.heap,
            state,
            result,
        ))
        .unwrap()
    }
}

fn done(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("unexpected callback: {step:?}");
    };
    result
}

fn returned(value: bool) -> BuiltinStep {
    BuiltinStep::Return(Value::Boolean(value))
}

/// The prototype must occur strictly above the instance in its chain.
/// Neither a primitive instance nor a non-callable ordinary receiver triggers
/// prototype lookup. The operator also rejects an invalid right operand.
#[test]
fn ordinary_prototypes() {
    let mut realm = Realm::new();
    let proto = realm.intrinsic(Intrinsic::TypeErrorPrototype);
    let error = Value::Object(realm.obj(ObjectKind::Error, Some(proto)));
    for constructor in [Intrinsic::TypeError, Intrinsic::Error, Intrinsic::Object] {
        let ctor = Value::Object(realm.intrinsic(constructor));
        assert_eq!(done(realm.op(error, ctor)), returned(true));
        assert_eq!(done(realm.op(Value::Null, ctor)), returned(false));
    }
    let ctor = Value::Object(realm.intrinsic(Intrinsic::TypeError));
    assert_eq!(done(realm.op(Value::Object(proto), ctor)), returned(false));
    for non_callable in [Value::Null, Value::Number(1.0), error] {
        assert_eq!(done(realm.op(error, non_callable)), TYPE_ERROR);
        assert_eq!(done(realm.ordinary(non_callable, error)), returned(false));
    }
    let function = Value::Object(realm.intrinsic(Intrinsic::FunctionPrototype));
    assert_eq!(done(realm.op(error, function)), TYPE_ERROR);
    assert_eq!(done(realm.op(Value::Null, function)), returned(false));
}

/// `Symbol.hasInstance` can be inherited by a non-callable target. Both the
/// getter and the method receive the target, and exceptions bypass `ToBoolean`.
#[test]
fn custom_method() {
    let mut realm = Realm::new();
    let base = realm.obj(ObjectKind::Ordinary, None);
    let target = Value::Object(realm.obj(ObjectKind::Ordinary, Some(base)));
    let symbol = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::HasInstance).unwrap());
    let getter = realm.intrinsic(Intrinsic::Object);
    let method = realm.intrinsic(Intrinsic::Array);
    realm.define(
        base,
        symbol,
        Kind::Accessor {
            get: Some(getter),
            set: None,
        },
    );
    let instance = Value::Number(123.0);
    assert_eq!(done(realm.ordinary(target, instance)), returned(false));
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.op(instance, target)
    else {
        panic!("expected getter");
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, target);
    assert!(args.as_ref().is_empty());
    assert_eq!(
        done(realm.resume(resume, Err(instance))),
        BuiltinStep::Throw(instance)
    );
    for bad in [Value::Null, Value::Undefined, Value::Boolean(false), target] {
        assert_eq!(done(realm.resume(resume, Ok(bad))), TYPE_ERROR);
    }
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.resume(resume, Ok(Value::Object(method)))
    else {
        panic!("expected custom method");
    };
    assert_eq!(callee, method);
    assert_eq!(receiver, target);
    assert_eq!(args.as_ref(), [instance]);
    assert_eq!(done(realm.resume(resume, Ok(target))), returned(true));
    assert_eq!(
        done(realm.resume(resume, Ok(Value::Number(-0.0)))),
        returned(false)
    );
    assert_eq!(
        done(realm.resume(resume, Err(instance))),
        BuiltinStep::Throw(instance)
    );
}

/// An accessor for prototype may change the instance's chain before returning.
/// It runs only for object instances and must return an object.
#[test]
fn prototype_accessor() {
    let mut realm = Realm::new();
    let ctor = realm.obj(
        ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
        None,
    );
    let instance = realm.obj(ObjectKind::Ordinary, None);
    let getter = realm.intrinsic(Intrinsic::Object);
    let prototype = realm
        .heap
        .find(&Local, &mut realm.budget, &b"prototype".map(u16::from))
        .unwrap()
        .unwrap();
    realm.define(
        ctor,
        PropertyKey::String(prototype),
        Kind::Accessor {
            get: Some(getter),
            set: None,
        },
    );
    assert_eq!(
        done(realm.op(Value::Null, Value::Object(ctor))),
        returned(false)
    );
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.op(Value::Object(instance), Value::Object(ctor))
    else {
        panic!("expected getter");
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(ctor));
    assert!(args.as_ref().is_empty());
    assert_eq!(done(realm.resume(resume, Ok(Value::Null))), TYPE_ERROR);
    let proto = realm.intrinsic(Intrinsic::ObjectPrototype);
    assert!(
        realm
            .heap
            .set_prototype(&Local, &mut realm.budget, instance, Some(proto))
            .unwrap()
    );
    assert_eq!(
        done(realm.resume(resume, Ok(Value::Object(proto)))),
        returned(true)
    );
}

/// Prototype traversal must charge every edge, including the last one.
#[test]
fn bounded_chain() {
    let mut realm = Realm::new();
    let ctor = Value::Object(realm.intrinsic(Intrinsic::Object));
    let mut instance = realm.intrinsic(Intrinsic::ObjectPrototype);
    ready(realm.heap.reserve(&Local, &mut realm.budget, 1000, 0)).unwrap();
    for _ in 0..1000 {
        instance = realm.obj(ObjectKind::Ordinary, Some(instance));
    }
    let value = Value::Object(instance);
    let before = realm.budget.used(Resource::Fuel);
    assert_eq!(done(realm.op(value, ctor)), returned(true));
    let needed = realm.budget.used(Resource::Fuel) - before;
    assert!(needed >= 1000);
    let mut policy = Policy::permissive();
    for limit in [0, needed - 1, needed] {
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut meter = Budget::new(&policy);
        let result = ready(jillclimb_instanceof::operator(
            &Local,
            &mut meter,
            &realm.heap,
            value,
            ctor,
        ));
        if limit < needed {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        } else {
            assert_eq!(done(result.unwrap()), returned(true));
        }
    }
}

/// Ordinary checks delegate bound functions back to the full operator even
/// for a primitive left operand. Deep delegation never recurses natively.
#[test]
fn bound_delegation() {
    let mut realm = Realm::new();
    let inner = realm.intrinsic(Intrinsic::Object);
    let proto = realm.intrinsic(Intrinsic::FunctionPrototype);
    let symbol = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::HasInstance).unwrap());
    let method = realm.intrinsic(Intrinsic::Array);
    let mut outer = inner;
    ready(realm.heap.reserve(&Local, &mut realm.budget, 4001, 0)).unwrap();
    for _ in 0..2000 {
        outer = realm
            .heap
            .create_bound_function(
                &Local,
                &mut realm.budget,
                outer,
                Some(proto),
                Value::Undefined,
                &[],
            )
            .unwrap();
    }
    let value = Value::Boolean(true);
    assert_eq!(done(realm.op(value, Value::Object(outer))), returned(false));
    realm.define(
        inner,
        symbol,
        Kind::Data {
            value: Value::Object(method),
            writable: true,
        },
    );
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = realm.ordinary(Value::Object(outer), value)
    else {
        panic!("missing inner @@hasInstance");
    };
    assert_eq!(callee, method);
    assert_eq!(receiver, Value::Object(inner));
    assert_eq!(args.as_ref(), [value]);
    assert_eq!(done(realm.resume(resume, Ok(value))), returned(true));
}

/// Scratch for a shared prototype walk belongs to the current call, even
/// when a host drops it while waiting for the next allocation.
#[test]
fn bound_scratch() {
    let mut realm = Realm::new();
    let inner = realm.intrinsic(Intrinsic::Object);
    let mut proto = realm.intrinsic(Intrinsic::FunctionPrototype);
    ready(realm.heap.reserve(&Local, &mut realm.budget, 1028, 0)).unwrap();
    for _ in 0..1024 {
        proto = realm.obj(ObjectKind::Ordinary, Some(proto));
    }
    let outer = Value::Object(
        realm
            .heap
            .create_bound_function(
                &Local,
                &mut realm.budget,
                inner,
                Some(proto),
                Value::Undefined,
                &[],
            )
            .unwrap(),
    );
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(size_of::<HeapSlot>()));
    let mut meter = Budget::new(&policy);
    meter.start_execution();
    let value = Value::Boolean(true);
    {
        let task = jillclimb_instanceof::operator(&Local, &mut meter, &realm.heap, value, outer);
        assert!(
            pin!(task)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert_eq!(meter.used(Resource::MemoryBytes), 0);
    let before = realm.budget.used(Resource::MemoryBytes);
    assert_eq!(done(realm.op(value, outer)), returned(false));
    assert_eq!(realm.budget.used(Resource::MemoryBytes), before);
}

/// A proxy may supply both the instance method and constructor prototype.
/// Walking the left operand's chain can itself need a guest callback.
#[test]
fn intercepted_checks() {
    let mut realm = Realm::new();
    let target = realm.obj(
        ObjectKind::Proxy {
            kind: jillclimb_heap::ProxyKind::Constructor,
            slots: None,
        },
        None,
    );
    let parent = realm.obj(
        ObjectKind::Proxy {
            kind: jillclimb_heap::ProxyKind::Object,
            slots: None,
        },
        None,
    );
    let instance = realm.obj(ObjectKind::Ordinary, Some(parent));
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::HasInstance).unwrap());
    let name = Value::String(
        realm
            .heap
            .find(&Local, &mut realm.budget, &b"prototype".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let ctor = Value::Object(target);
    let get = realm.intrinsic(Intrinsic::ReflectGet);
    let proto = realm.intrinsic(Intrinsic::ReflectGetPrototypeOf);
    let callback = |step: CallStep<Resume>, expected, parameters: &[Value]| {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected internal method")
        };
        assert_eq!(callee, expected);
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(args.as_ref(), parameters);
        resume
    };
    let step = realm.op(Value::Object(instance), ctor);
    let next = callback(step, get, &[ctor, symbol, ctor]);
    let step = realm.resume(next, Ok(Value::Null));
    let next = callback(step, get, &[ctor, name, ctor]);
    let searched = realm.intrinsic(Intrinsic::ObjectPrototype);
    let step = realm.resume(next, Ok(Value::Object(searched)));
    let next = callback(step, proto, &[Value::Object(parent)]);
    assert_eq!(
        done(realm.resume(next, Err(ctor))),
        BuiltinStep::Throw(ctor)
    );
    assert_eq!(done(realm.resume(next, Ok(Value::Null))), returned(false));
    assert_eq!(
        done(realm.resume(next, Ok(Value::Object(searched)))),
        returned(true)
    );
    // Returning an earlier object is legal until a later callback ends the search.
    let step = realm.resume(next, Ok(Value::Object(instance)));
    let next = callback(step, proto, &[Value::Object(parent)]);
    let inserted = realm.obj(ObjectKind::Ordinary, Some(searched));
    assert_eq!(
        done(realm.resume(next, Ok(Value::Object(inserted)))),
        returned(true)
    );
}
