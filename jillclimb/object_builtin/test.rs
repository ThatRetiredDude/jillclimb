#![forbid(unsafe_code)]
#![cfg(test)]

use call::BuiltinStep::Return;
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use policy::{Budget, Policy};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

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

    fn call(&mut self, method: ObjectMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        let call = Call {
            receiver,
            new_target: None,
            args,
        };
        ready(object_builtin::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn object(&mut self, prototype: Value) -> ObjectId {
        let Return(Value::Object(object)) =
            self.call(ObjectMethod::Create, Value::Undefined, &[prototype])
        else {
            panic!()
        };
        object
    }

    fn put(&mut self, object: ObjectId, name: &str, value: Value) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, name.len())).unwrap();
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    key,
                    Descriptor::data(value).into()
                )
                .unwrap()
        );
    }
}

/// Defining a numeric key returns the original object. Descriptor reflection
/// creates a distinct object with the realm's original Object prototype.
#[test]
fn definition_and_integrity() {
    let mut realm = Realm::new();
    let target = Value::Object(realm.object(Value::Null));
    let attributes = realm.object(Value::Null);
    realm.put(attributes, "value", Value::Null);
    realm.put(attributes, "writable", Value::Boolean(true));
    let key = Value::Number(-0.0);
    let args = [target, key, Value::Object(attributes)];
    assert_eq!(
        realm.call(ObjectMethod::DefineProperty, Value::Null, &args),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::HasOwnProperty, target, &[Value::Number(0.0)]),
        Return(Value::Boolean(true))
    );
    assert_eq!(
        realm.call(ObjectMethod::PropertyIsEnumerable, target, &[key]),
        Return(Value::Boolean(false))
    );
    let Return(Value::Object(copy)) =
        realm.call(ObjectMethod::GetOwnPropertyDescriptor, Value::Null, &args)
    else {
        panic!()
    };
    assert_ne!(copy, attributes);
    assert_eq!(
        realm.heap.prototype(copy).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    assert_eq!(
        realm.call(ObjectMethod::Seal, Value::Null, &[target]),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsFrozen, Value::Null, &[target]),
        Return(Value::Boolean(false))
    );
    assert_eq!(
        realm.call(ObjectMethod::Freeze, Value::Null, &[target]),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsFrozen, Value::Null, &[target]),
        Return(Value::Boolean(true))
    );
    assert_eq!(
        realm.call(ObjectMethod::DefineProperty, Value::Null, &args),
        TYPE_ERROR
    );
}

/// Static and legacy setters handle invalid prototypes differently.
/// Prototype cycles and mutation of the intrinsic Object prototype fail.
#[test]
fn prototypes() {
    let mut realm = Realm::new();
    let root = Value::Object(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let parent = Value::Object(realm.object(root));
    let child = Value::Object(realm.object(parent));
    assert_eq!(
        realm.call(ObjectMethod::GetPrototypeOf, Value::Null, &[child]),
        Return(parent)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsPrototypeOf, root, &[child]),
        Return(Value::Boolean(true))
    );
    for args in [
        [parent, child],
        [root, parent],
        [child, Value::Boolean(false)],
    ] {
        assert_eq!(
            realm.call(ObjectMethod::SetPrototypeOf, Value::Null, &args),
            TYPE_ERROR
        );
    }
    assert_eq!(
        realm.call(ObjectMethod::ProtoSet, child, &[Value::Undefined]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(ObjectMethod::ProtoGet, child, &[]),
        Return(parent)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsPrototypeOf, Value::Null, &[Value::Null]),
        Return(Value::Boolean(false))
    );
}

/// Getter lookup traverses prototypes without calling the function. The own
/// property check still distinguishes the inheriting child.
#[test]
fn inherited_getter() {
    let mut realm = Realm::new();
    let parent = Value::Object(realm.object(Value::Null));
    let child = Value::Object(realm.object(parent));
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap());
    let key = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        realm.call(ObjectMethod::DefineGetter, parent, &[key, getter]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(ObjectMethod::LookupGetter, child, &[key]),
        Return(getter)
    );
    assert_eq!(
        realm.call(ObjectMethod::HasOwn, Value::Null, &[child, key]),
        Return(Value::Boolean(false))
    );
    assert_eq!(
        realm.call(ObjectMethod::DefineSetter, child, &[key, child]),
        TYPE_ERROR
    );
}

/// Fallback tags use internal slots. An inherited string tag overrides
/// them and can contain an unpaired UTF-16 surrogate.
#[test]
fn tags() {
    let mut realm = Realm::new();
    let Return(Value::String(tag)) = realm.call(ObjectMethod::ToString, Value::Number(0.0), &[])
    else {
        panic!()
    };
    assert_eq!(
        realm.heap.string(tag).unwrap(),
        "[object Number]".encode_utf16().collect::<Vec<_>>()
    );
    let parent = realm.object(Value::Null);
    let child = Value::Object(realm.object(Value::Object(parent)));
    let key = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    ready(realm.heap.reserve(&Local, &mut realm.budget, 2, 1)).unwrap();
    let id = realm
        .heap
        .intern(&Local, &mut realm.budget, &[0xd800])
        .unwrap();
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                parent,
                key,
                Descriptor::data(Value::String(id)).into()
            )
            .unwrap()
    );
    let Return(Value::String(tag)) = realm.call(ObjectMethod::ToString, child, &[]) else {
        panic!()
    };
    assert_eq!(
        realm.heap.string(tag).unwrap(),
        "[object "
            .encode_utf16()
            .chain([0xd800, 93])
            .collect::<Vec<_>>()
    );
}

/// Object passed as a constructor with a distinct new target ignores its
/// value argument and uses that target's prototype.
#[test]
fn alternate_new_target() {
    let mut realm = Realm::new();
    let target = realm.heap.intrinsic(Intrinsic::Array).unwrap();
    let args = &[Value::Number(1.0)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args,
    };
    let Return(Value::Object(id)) = ready(object_builtin::call(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        ObjectMethod::Constructor,
        call,
    ))
    .unwrap() else {
        panic!()
    };
    assert_eq!(realm.heap.kind(id).unwrap(), ObjectKind::Ordinary);
    assert_eq!(
        realm.heap.prototype(id).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let Return(Value::Object(boxed)) =
        realm.call(ObjectMethod::Constructor, Value::Undefined, args)
    else {
        panic!()
    };
    assert_eq!(realm.heap.kind(boxed).unwrap(), ObjectKind::Number(1.0));
}
