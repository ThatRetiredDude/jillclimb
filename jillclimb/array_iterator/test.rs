#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Builtin, Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 20, 64)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        for name in [
            Intrinsic::ObjectPrototype,
            Intrinsic::StringPrototype,
            Intrinsic::ArrayPrototype,
            Intrinsic::ArrayIteratorPrototype,
        ] {
            let id = heap
                .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            heap.install_intrinsic(name, id).unwrap();
        }
        Self { heap, budget }
    }

    fn array(&mut self, length: u32) -> ObjectId {
        let prototype = self.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        self.heap
            .create_object(
                &Local,
                &mut self.budget,
                ObjectKind::Array {
                    length,
                    writable: true,
                },
                Some(prototype),
            )
            .unwrap()
    }

    fn define(&mut self, object: ObjectId, name: &str, descriptor: Descriptor) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, name.len())).unwrap();
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, descriptor.into())
                .unwrap()
        );
    }

    fn data(&mut self, object: ObjectId, name: &str) -> Value {
        let units: Vec<_> = name.encode_utf16().collect();
        let key = PropertyKey::String(
            self.heap
                .find(&Local, &mut self.budget, &units)
                .unwrap()
                .unwrap(),
        );
        let field = self
            .heap
            .own(&Local, &mut self.budget, object, key)
            .unwrap()
            .unwrap();
        let Kind::Data {
            value,
            writable: true,
        } = field.kind
        else {
            panic!()
        };
        assert!(field.configurable && field.enumerable);
        value
    }

    fn call(
        &mut self,
        method: ArrayMethod,
        receiver: Value,
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        let call = Call {
            receiver,
            args: &[],
            new_target: None,
        };
        ready(array_iterator::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
    }

    fn object(&mut self, method: ArrayMethod, receiver: Value) -> ObjectId {
        let BuiltinStep::Return(Value::Object(id)) = self.call(method, receiver).unwrap() else {
            panic!()
        };
        id
    }

    fn next(&mut self, iterator: ObjectId) -> Option<Value> {
        let result = self.object(ArrayMethod::Next, Value::Object(iterator));
        let value = self.data(result, "value");
        match self.data(result, "done") {
            Value::Boolean(false) => Some(value),
            Value::Boolean(true) => {
                assert_eq!(value, Value::Undefined);
                None
            }
            _ => panic!(),
        }
    }
}

/// Iteration observes live lengths and inherited elements, yields
/// undefined at holes, and never resumes after exhaustion.
#[test]
fn live_values() {
    let mut realm = Realm::new(&Policy::default());
    let parent = realm.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    let array = realm.array(2);
    let iter = realm.object(ArrayMethod::Values, Value::Object(array));
    assert_eq!(
        realm.heap.prototype(iter).unwrap(),
        Some(
            realm
                .heap
                .intrinsic(Intrinsic::ArrayIteratorPrototype)
                .unwrap()
        )
    );
    realm.define(parent, "0", Descriptor::data(Value::Number(11.0)));
    assert_eq!(realm.next(iter), Some(Value::Number(11.0)));
    assert_eq!(realm.next(iter), Some(Value::Undefined));
    realm.define(array, "2", Descriptor::data(Value::Null));
    assert_eq!(realm.next(iter), Some(Value::Null));
    assert_eq!(realm.next(iter), None);
    realm.define(array, "3", Descriptor::data(Value::Number(4.0)));
    assert_eq!(realm.next(iter), None);
}

/// Entries are fresh intrinsic arrays. Applying the generic method
/// to a string reads individual UTF-16 units rather than code points.
#[test]
fn boxed_string_entries() {
    let mut realm = Realm::new(&Policy::default());
    let string = realm
        .heap
        .intern(&Local, &mut realm.budget, &[0xd802, 0xdc01])
        .unwrap();
    let iter = realm.object(ArrayMethod::Entries, Value::String(string));
    let mut previous = None;
    for (index, unit) in [(0.0, 0xd802), (1.0, 0xdc01)] {
        let Some(Value::Object(entry)) = realm.next(iter) else {
            panic!()
        };
        assert_ne!(Some(entry), previous);
        previous = Some(entry);
        assert_eq!(
            realm.heap.kind(entry).unwrap(),
            ObjectKind::Array {
                length: 2,
                writable: true
            }
        );
        assert_eq!(
            realm.heap.prototype(entry).unwrap(),
            Some(realm.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
        );
        assert_eq!(realm.data(entry, "0"), Value::Number(index));
        let Value::String(character) = realm.data(entry, "1") else {
            panic!()
        };
        assert_eq!(realm.heap.string(character).unwrap(), [unit]);
    }
    assert_eq!(realm.next(iter), None);
}

/// Keys must skip element getters. Calling next without iterator
/// internal slots or creating an iterator on nullish input throws.
#[test]
fn keys_and_brand() {
    let mut realm = Realm::new(&Policy::default());
    let array = realm.array(1);
    let getter = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::Keys)),
            None,
        )
        .unwrap();
    realm.define(
        array,
        "0",
        Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
        },
    );
    let iter = realm.object(ArrayMethod::Keys, Value::Object(array));
    assert_eq!(realm.next(iter), Some(Value::Number(0.0)));
    assert_eq!(realm.next(iter), None);
    for (method, receiver) in [
        (ArrayMethod::Next, Value::Object(array)),
        (ArrayMethod::Next, Value::Boolean(false)),
        (ArrayMethod::Values, Value::Null),
        (ArrayMethod::Keys, Value::Undefined),
    ] {
        assert_eq!(
            realm.call(method, receiver).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// Exhaustion at any fuel boundary must publish neither a partial
/// entry and result nor a new index. The exact budget succeeds.
#[test]
fn atomic_step() {
    let prepare = |policy: &Policy| {
        let mut realm = Realm::new(policy);
        let array = realm.array(1);
        let iterator = realm.object(ArrayMethod::Entries, Value::Object(array));
        (realm, iterator)
    };
    let mut policy = Policy::permissive();
    let (mut realm, iterator) = prepare(&policy);
    let start = realm.budget.used(Resource::Fuel);
    let expected = realm.object(ArrayMethod::Next, Value::Object(iterator));
    let end = realm.budget.used(Resource::Fuel);
    let Value::Object(entry) = realm.data(expected, "value") else {
        panic!()
    };
    for limit in start..=end {
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let (mut realm, iterator) = prepare(&policy);
        let initial = realm.heap.kind(iterator).unwrap();
        let result = realm.call(ArrayMethod::Next, Value::Object(iterator));
        if limit == end {
            assert_eq!(
                result.unwrap(),
                BuiltinStep::Return(Value::Object(expected))
            );
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(realm.heap.kind(iterator).unwrap(), initial);
            assert!(matches!(realm.heap.kind(entry), Err(Fault::InvalidState)));
            assert!(matches!(
                realm.heap.kind(expected),
                Err(Fault::InvalidState)
            ));
        }
    }
}
