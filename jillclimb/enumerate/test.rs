#![forbid(unsafe_code)]
#![cfg(test)]

use enumerate::{next, start};
use heap::{ForInId, Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, StringId, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 40;
        ready(heap.reserve(&Local, &mut budget, slots, 128)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self, prototype: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, prototype)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, name: &str, enumerable: bool) -> StringId {
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        let descriptor = Descriptor {
            enumerable,
            ..Descriptor::data(Value::Null)
        };
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    id,
                    PropertyKey::String(key),
                    descriptor.into()
                )
                .unwrap()
        );
        key
    }

    fn start(&mut self, value: Value) -> Value {
        ready(start(&Local, &mut self.budget, &mut self.heap, value)).unwrap()
    }

    fn next(&mut self, iterator: Value) -> Value {
        ready(next(&Local, &mut self.budget, &mut self.heap, iterator)).unwrap()
    }
}

/// Index keys precede insertion-ordered names at each level. Symbols never
/// appear, and non-enumerable own names still shadow prototype properties.
#[test]
fn order_and_shadowing() {
    let mut r = Realm::new(&Policy::default());
    let parent = r.object(None);
    let inherited = r.define(parent, "1", true);
    r.define(parent, "hidden", true);
    r.define(parent, "a", true);
    let object = r.object(Some(parent));
    let a = r.define(object, "a", true);
    r.define(object, "hidden", false);
    let two = r.define(object, "2", true);
    let zero = r.define(object, "0", true);
    let symbol = r.heap.create_symbol(&Local, &mut r.budget, None).unwrap();
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                object,
                PropertyKey::Symbol(symbol),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let iterator = r.start(Value::Object(object));
    for name in [zero, two, a, inherited] {
        assert_eq!(r.next(iterator), Value::String(name));
    }
    assert_eq!(r.next(iterator), Value::Undefined);
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// A level's keys are captured once. Descriptor and prototype links
/// are read after intervening mutations, even following its last key.
#[test]
fn mutations() {
    let mut r = Realm::new(&Policy::default());
    let object = r.object(None);
    let a = r.define(object, "a", true);
    let gone = r.define(object, "gone", true);
    let b = r.define(object, "b", false);
    let iterator = r.start(Value::Object(object));
    assert_eq!(r.next(iterator), Value::String(a));
    assert!(
        r.heap
            .delete(&Local, &mut r.budget, object, PropertyKey::String(gone))
            .unwrap()
    );
    r.define(object, "added", true);
    r.define(object, "b", true);
    assert_eq!(r.next(iterator), Value::String(b));
    let parent = r.object(None);
    r.define(parent, "a", true);
    r.define(parent, "gone", true);
    assert!(
        r.heap
            .set_prototype(&Local, &mut r.budget, object, Some(parent))
            .unwrap()
    );
    assert_eq!(r.next(iterator), Value::String(gone));
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// Boxed strings enumerate UTF-16 indices, including lone surrogates.
/// Nullish inputs are empty and other primitives inherit their realm prototype.
#[test]
fn primitives() {
    let mut r = Realm::new(&Policy::default());
    let parent = r.object(None);
    let inherited = r.define(parent, "length", true);
    r.heap
        .install_intrinsic(Intrinsic::StringPrototype, parent)
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::NumberPrototype, parent)
        .unwrap();
    for value in [Value::Null, Value::Undefined] {
        let iterator = r.start(value);
        assert_eq!(r.next(iterator), Value::Undefined);
    }
    let iterator = r.start(Value::Number(0.0));
    assert_eq!(r.next(iterator), Value::String(inherited));
    assert_eq!(r.next(iterator), Value::Undefined);
    let text = r.heap.intern(&Local, &mut r.budget, &[0xd800; 12]).unwrap();
    let iterator = r.start(Value::String(text));
    for i in 0..12 {
        let Value::String(key) = r.next(iterator) else {
            panic!("missing index {i}")
        };
        let name = String::from_utf16(r.heap.string(key).unwrap()).unwrap();
        assert_eq!(name, i.to_string());
    }
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// Staging never advances the iterator on exhaustion. Key records cannot
/// be reinterpreted as JS objects or used by a different iterator.
#[test]
fn atomicity_and_ownership() {
    let mut r = Realm::new(&Policy::permissive());
    let target = r.object(None);
    r.define(target, "a", false);
    let b = r.define(target, "b", true);
    r.define(target, "c", true);
    let input = Value::Object(target);
    for value in [
        input,
        Value::Undefined,
        Value::Object(ObjectId::new(u32::MAX)),
    ] {
        assert_eq!(
            ready(next(&Local, &mut r.budget, &mut r.heap, value)),
            Err(Fault::InvalidState)
        );
    }
    let iterator = r.start(input);
    let Value::Object(id) = iterator else {
        panic!()
    };
    let initial = r.heap.for_in(ForInId(id.index())).unwrap();
    assert_eq!(r.heap.check_value(iterator), Err(Fault::InvalidState));
    assert_eq!(r.heap.extensible(id), Err(Fault::InvalidState));
    let copy = r.start(input);
    let before = r.budget.used(Resource::Fuel);
    assert_eq!(r.next(copy), Value::String(b));
    let fuel = r.budget.used(Resource::Fuel) - before;
    for limit in 0..fuel {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            ready(next(&Local, &mut budget, &mut r.heap, iterator)),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(r.heap.for_in(ForInId(id.index())).unwrap(), initial);
    }
    assert_eq!(r.next(iterator), Value::String(b));
    let state = r.heap.for_in(ForInId(id.index())).unwrap();
    let key = state.pending.unwrap();
    assert_eq!(
        r.heap.check_value(Value::Object(ObjectId::new(key.0))),
        Err(Fault::InvalidState)
    );
    let Value::Object(other) = copy else { panic!() };
    r.heap
        .batch()
        .commit_for_in(&Local, &mut r.budget, ForInId(other.index()), state)
        .unwrap();
    assert_eq!(
        ready(next(&Local, &mut r.budget, &mut r.heap, copy)),
        Err(Fault::InvalidState)
    );
}
