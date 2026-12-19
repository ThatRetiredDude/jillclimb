#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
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

    fn getter(&mut self, object: ObjectId, key: &str) -> ObjectId {
        let getter = self
            .heap
            .create_object(
                &Local,
                &mut self.budget,
                ObjectKind::Builtin(Builtin::Array(ArrayMethod::Keys)),
                None,
            )
            .unwrap();
        self.define(
            object,
            key,
            Descriptor {
                kind: Kind::Accessor {
                    get: Some(getter),
                    set: None,
                },
                ..Descriptor::data(Value::Null)
            },
        );
        getter
    }

    fn callback(
        &mut self,
        iterator: ObjectId,
        source: ObjectId,
        getter: ObjectId,
    ) -> jillclimb_array_iterator::Resume {
        let call = Call {
            receiver: Value::Object(iterator),
            new_target: None,
            args: &[],
        };
        let step = ready(jillclimb_array_iterator::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            ArrayMethod::Next,
            call,
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected getter, got {step:?}")
        };
        assert_eq!(callee, getter);
        assert_eq!(receiver, Value::Object(source));
        assert!(args.as_ref().is_empty());
        resume
    }

    fn resume(
        &mut self,
        resume: jillclimb_array_iterator::Resume,
        result: Result<Value, Value>,
    ) -> BuiltinStep {
        let step = ready(jillclimb_array_iterator::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            resume,
            result,
        ))
        .unwrap();
        let CallStep::Complete(step) = step else {
            panic!("expected completion, got {step:?}")
        };
        step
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
        let CallStep::Complete(step) = ready(jillclimb_array_iterator::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))?
        else {
            panic!("unexpected guest callback")
        };
        Ok(step)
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
    realm.getter(array, "0");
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

/// A throwing length getter leaves the cursor alone. A nested call that
/// exhausts the iterator cannot be undone by the suspended outer call.
#[test]
fn reentrant_length() {
    let mut r = Realm::new(&Policy::default());
    let object = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let getter = r.getter(object, "length");
    r.define(object, "0", Descriptor::data(Value::Boolean(true)));
    let iterator = r.object(ArrayMethod::Values, Value::Object(object));
    let initial = r.heap.kind(iterator).unwrap();
    let throwing = r.callback(iterator, object, getter);
    assert_eq!(
        r.resume(throwing, Err(Value::Object(object))),
        BuiltinStep::Throw(Value::Object(object))
    );
    assert_eq!(r.heap.kind(iterator).unwrap(), initial);
    let outer = r.callback(iterator, object, getter);
    let nested = r.callback(iterator, object, getter);
    let BuiltinStep::Return(Value::Object(done)) = r.resume(nested, Ok(Value::Null)) else {
        panic!()
    };
    assert_eq!(r.data(done, "done"), Value::Boolean(true));
    let BuiltinStep::Return(Value::Object(result)) = r.resume(outer, Ok(Value::Number(1.0))) else {
        panic!()
    };
    assert_eq!(r.data(result, "done"), Value::Boolean(false));
    assert_eq!(r.data(result, "value"), Value::Boolean(true));
    assert_eq!(r.next(iterator), None);
}

/// An element getter sees the consumed index. Both a throw and a
/// normal return preserve any later progress from nested calls.
#[test]
fn reentrant_element() {
    for throws in [false, true] {
        let mut r = Realm::new(&Policy::default());
        let array = r.array(2);
        let parent = r.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        let getter = r.getter(parent, "0");
        r.define(array, "1", Descriptor::data(Value::Null));
        let iterator = r.object(ArrayMethod::Entries, Value::Object(array));
        let step = r.callback(iterator, array, getter);
        let Some(Value::Object(next)) = r.next(iterator) else {
            panic!()
        };
        assert_eq!(r.data(next, "0"), Value::Number(1.0));
        assert_eq!(r.data(next, "1"), Value::Null);
        if throws {
            assert_eq!(
                r.resume(step, Err(Value::Object(array))),
                BuiltinStep::Throw(Value::Object(array))
            );
        } else {
            let BuiltinStep::Return(Value::Object(result)) =
                r.resume(step, Ok(Value::Object(array)))
            else {
                panic!()
            };
            let Value::Object(entry) = r.data(result, "value") else {
                panic!()
            };
            assert_eq!(r.data(entry, "0"), Value::Number(0.0));
            assert_eq!(r.data(entry, "1"), Value::Object(array));
        }
        assert_eq!(r.next(iterator), None);
    }
}

/// Once a getter has run, interruption cannot publish a new result
/// or undo the index advancement visible to guest code.
#[test]
fn interrupted_getter() {
    let prepare = |policy: &Policy| {
        let mut r = Realm::new(policy);
        let array = r.array(1);
        let getter = r.getter(array, "0");
        let iterator = r.object(ArrayMethod::Entries, Value::Object(array));
        let resume = r.callback(iterator, array, getter);
        ready(r.heap.reserve(&Local, &mut r.budget, 16, 16)).unwrap();
        (r, iterator, resume)
    };
    let mut policy = Policy::permissive();
    let (mut reference, iter, callback) = prepare(&policy);
    policy.set(
        Resource::Fuel,
        Limit::Finite(reference.budget.used(Resource::Fuel)),
    );
    let (mut r, iterator, resume) = prepare(&policy);
    let advanced = r.heap.kind(iterator).unwrap();
    let before = r.heap.slot_count().unwrap();
    let interrupted = ready(jillclimb_array_iterator::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        resume,
        Ok(Value::Null),
    ));
    assert!(matches!(interrupted, Err(Fault::Exhausted(Resource::Fuel))));
    assert_eq!(r.heap.slot_count().unwrap(), before);
    assert_eq!(r.heap.kind(iterator).unwrap(), advanced);
    // A fresh meter cannot issue the result even if it fits existing storage.
    let mut peer = Budget::new(&Policy::permissive());
    assert!(matches!(
        ready(jillclimb_array_iterator::resume(
            &Local,
            &mut peer,
            &mut r.heap,
            resume,
            Ok(Value::Null)
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(jillclimb_array_iterator::begin(
            &Local,
            &mut peer,
            &mut r.heap,
            ArrayMethod::Next,
            Call {
                receiver: Value::Object(iterator),
                new_target: None,
                args: &[]
            }
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(r.heap.kind(iterator).unwrap(), advanced);
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(r.heap.slot_count().unwrap(), before);
    assert!(matches!(
        reference.resume(callback, Ok(Value::Null)),
        BuiltinStep::Return(_)
    ));
    assert_eq!(reference.next(iter), None);
}

/// An intercepted element Get carries the original receiver and the
/// already advanced cursor even when the proxy is on the prototype chain.
#[test]
fn inherited_index_trap() {
    let prepare = |policy: &Policy| {
        let mut r = Realm::new(policy);
        let get = r
            .heap
            .create_object(
                &Local,
                &mut r.budget,
                ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get)),
                None,
            )
            .unwrap();
        r.heap
            .install_intrinsic(Intrinsic::ReflectGet, get)
            .unwrap();
        let array = r.array(4124);
        let root = r.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let proxy = r
            .heap
            .create_object(
                &Local,
                &mut r.budget,
                ObjectKind::Proxy {
                    kind: ProxyKind::Object,
                    slots: Some(ProxySlots {
                        target: root,
                        handler: root,
                    }),
                },
                None,
            )
            .unwrap();
        assert!(
            r.heap
                .set_prototype(&Local, &mut r.budget, array, Some(proxy))
                .unwrap()
        );
        let iter = r.object(ArrayMethod::Values, Value::Object(array));
        let call = Call {
            receiver: Value::Object(iter),
            new_target: None,
            args: &[],
        };
        let length = jillclimb_length::Length::new(4124).unwrap();
        for _ in 0..4123 {
            let step = r
                .heap
                .array_cursor(iter)
                .unwrap()
                .advance(&r.heap, length)
                .unwrap();
            r.heap
                .batch()
                .commit_array_step(&Local, &mut r.budget, step)
                .unwrap();
        }
        (r, get, array, proxy, iter, call)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut r, get, array, proxy, iter, call) = prepare(&policy);
        let first = r.budget.used(Resource::Fuel);
        let step = ready(jillclimb_array_iterator::begin(
            &Local,
            &mut r.budget,
            &mut r.heap,
            ArrayMethod::Next,
            call,
        ))
        .unwrap();
        // Each cutoff belongs to the payer that issued that iterator.
        for fuel in first..r.budget.used(Resource::Fuel) {
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let (mut probe, _, _, _, cursor, call) = prepare(&limited);
            let before = probe.heap.slot_count().unwrap();
            let initial = probe.heap.kind(cursor).unwrap();
            assert!(matches!(
                ready(jillclimb_array_iterator::begin(
                    &Local,
                    &mut probe.budget,
                    &mut probe.heap,
                    ArrayMethod::Next,
                    call,
                )),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
            assert_eq!(probe.heap.slot_count().unwrap(), before, "fuel {fuel}");
            assert_eq!(probe.heap.kind(cursor).unwrap(), initial);
        }
        let CallStep::Call {
            callee,
            args: Arguments::Three([owner, Value::String(name), receiver]),
            resume,
            ..
        } = step
        else {
            panic!("expected intercepted get")
        };
        assert_eq!(callee, get);
        assert_eq!(owner, Value::Object(proxy));
        assert_eq!(r.heap.string(name).unwrap(), b"4123".map(u16::from));
        assert_eq!(receiver, Value::Object(array));
        assert_eq!(r.next(iter), None);
        assert_eq!(
            r.resume(resume, Err(Value::Null)),
            BuiltinStep::Throw(Value::Null)
        );
        assert_eq!(r.next(iter), None);
    }
}

/// A detached getter must return to the issuing heap before it advances
/// the iterator or publishes an entry. Matching slot numbers cannot prove it.
#[test]
fn iterator_getter_owner() {
    for length in [true, false] {
        let prepare = || {
            let mut r = Realm::new(&Policy::default());
            let (source, getter, method) = if length {
                let source = r
                    .heap
                    .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
                    .unwrap();
                (source, r.getter(source, "length"), ArrayMethod::Keys)
            } else {
                let source = r.array(2);
                let parent = r.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
                (source, r.getter(parent, "0"), ArrayMethod::Entries)
            };
            let iterator = r.object(method, Value::Object(source));
            let next = r.callback(iterator, source, getter);
            (r, iterator, next)
        };
        let (mut one, iterator, pending) = prepare();
        let (mut peer, other, local) = prepare();
        assert_eq!(iterator, other);
        let before = peer.heap.kind(other).unwrap();
        let slots = peer.heap.slot_count().unwrap();
        let fuel = peer.budget.used(Resource::Fuel);
        let result = Ok(Value::Number(1.0));
        assert!(matches!(
            ready(jillclimb_array_iterator::resume(
                &Local,
                &mut peer.budget,
                &mut peer.heap,
                pending,
                result
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        assert_eq!(peer.heap.slot_count().unwrap(), slots);
        assert_eq!(peer.heap.kind(other).unwrap(), before);
        assert_eq!(one.resume(pending, result), peer.resume(local, result));
    }
}
