//! Observation order and errors across guest calls in property definition.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, assert_intrinsic_error, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_property_definition::Resume;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TRUE: BuiltinStep = Return(Value::Boolean(true));

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    array: ObjectId,
    length: PropertyKey,
    argument: ObjectId,
    function: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 10, 40)).unwrap();
        let array = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length: 7,
                    writable: true,
                },
                None,
            )
            .unwrap();
        let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
        let argument = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let function = heap.intrinsic(Intrinsic::Number).unwrap();
        let mut realm = Self {
            budget,
            heap,
            array,
            length,
            argument,
            function,
        };
        realm.set_conversion(function);
        realm
    }

    fn set_conversion(&mut self, callee: ObjectId) {
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        let descriptor = Descriptor::data(Value::Object(callee)).into();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, self.argument, key, descriptor)
                .unwrap()
        );
    }

    fn length(&self) -> u32 {
        let ObjectKind::Array { length, .. } = self.heap.kind(self.array).unwrap() else {
            panic!("lost array");
        };
        length
    }

    fn call(&self, step: CallStep<Resume>, expected: ObjectId) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected numeric conversion, got {step:?}");
        };
        assert_eq!(callee, expected);
        assert_eq!(receiver, Value::Object(self.argument));
        let [Value::String(hint)] = args.as_ref() else {
            panic!("expected hint");
        };
        assert_eq!(self.heap.string(*hint).unwrap(), b"number".map(u16::from));
        resume
    }

    fn start(&mut self) -> Resume {
        let update = Partial::value(Value::Object(self.argument));
        let step = ready(jillclimb_property_definition::partial(
            &Local,
            &mut self.budget,
            &mut self.heap,
            self.array,
            self.length,
            update,
        ))
        .unwrap();
        self.call(step, self.function)
    }

    fn resume(&mut self, next: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(jillclimb_property_definition::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }
}

fn finish(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("unexpected call {step:?}");
    };
    result
}

/// A numeric definition and its Array length update commit together.
/// Every earlier fuel cutoff leaves both the name and the index absent.
#[test]
fn atomic_index_definition() {
    let initial = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = || {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&Local, &mut budget, 4, 4)).unwrap();
            let array = heap
                .create_object(&Local, &mut budget, initial, None)
                .unwrap();
            let attrs = heap
                .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            (heap, budget, array, Value::Object(attrs))
        };
        let key = Value::Number(3028.0);
        let (mut heap, mut budget, array, attrs) = setup();
        let start = budget.used(Resource::Fuel);
        let step = ready(jillclimb_property_definition::define(
            &Local,
            &mut budget,
            &mut heap,
            array,
            key,
            attrs,
        ))
        .unwrap();
        assert_eq!(finish(step), TRUE);
        let cost = budget.used(Resource::Fuel) - start;
        let (heap, mut inspection, array, attrs) = setup();
        let before = heap.slot_count().unwrap();
        for limit in 0..=cost {
            let mut bounded = policy.clone();
            bounded.set(Resource::Fuel, Limit::Finite(limit));
            let mut budget = Budget::new(&bounded);
            let mut heap = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
            let result = ready(jillclimb_property_definition::define(
                &Local,
                &mut budget,
                &mut heap,
                array,
                key,
                attrs,
            ));
            if limit == cost {
                assert_eq!(finish(result.unwrap()), TRUE);
                assert!(matches!(
                    heap.kind(array).unwrap(),
                    ObjectKind::Array { length: 3029, .. }
                ));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(heap.kind(array).unwrap(), initial);
                assert_eq!(heap.slot_count().unwrap(), before);
                assert!(
                    heap.find_index(&Local, &mut inspection, 3028)
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}

/// `ArraySetLength` converts the original value twice. Only the second
/// Number must equal the first result's unsigned 32-bit conversion.
#[test]
fn independent_numeric_conversions() {
    let mut realm = Realm::new();
    for (first, second, length) in [
        (4_294_967_299.0, 3.0, Some(3)),
        (1.2, 1.0, Some(1)),
        (f64::NAN, -0.0, Some(0)),
        (-1.0, f64::from(u32::MAX), Some(u32::MAX)),
        (2.0, 2.1, None),
        (0.0, f64::NAN, None),
    ] {
        let before = realm.length();
        let next = realm.start();
        let step = realm.resume(next, Ok(Value::Number(first)));
        let next = realm.call(step, realm.function);
        assert_eq!(realm.length(), before);
        let result = finish(realm.resume(next, Ok(Value::Number(second))));
        if let Some(length) = length {
            assert_eq!(result, TRUE);
            assert_eq!(realm.length(), length);
        } else {
            assert_intrinsic_error(&realm.heap, result, ErrorKind::Range);
            assert_eq!(realm.length(), before);
        }
    }
}

/// Re-read the conversion hook and inspect the current property only
/// after both calls. An exception cannot publish the proposed value.
#[test]
fn reentrant_effects() {
    let mut realm = Realm::new();
    let next = realm.start();
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        finish(realm.resume(next, Ok(symbol))),
        Error(ErrorKind::Type)
    );
    let next = realm.start();
    assert_eq!(finish(realm.resume(next, Err(symbol))), Throw(symbol));
    let next = realm.start();
    let changed = realm.heap.intrinsic(Intrinsic::Boolean).unwrap();
    realm.set_conversion(changed);
    let step = realm.resume(next, Ok(Value::Number(2.0)));
    let next = realm.call(step, changed);
    let descriptor = Descriptor {
        enumerable: false,
        configurable: false,
        kind: Kind::Data {
            value: Value::Number(7.0),
            writable: false,
        },
    };
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                realm.array,
                realm.length,
                descriptor.into()
            )
            .unwrap()
    );
    assert_eq!(
        finish(realm.resume(next, Ok(Value::Number(2.0)))),
        Return(Value::Boolean(false))
    );
    assert_eq!(realm.length(), 7);
}

fn value_getter(realm: &mut Realm) -> ObjectId {
    let attrs = realm
        .heap
        .create_object(&Local, &mut realm.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(
        realm
            .heap
            .intern_str(&Local, &mut realm.budget, "value")
            .unwrap(),
    );
    let descriptor = Descriptor {
        enumerable: true,
        configurable: true,
        kind: Kind::Accessor {
            get: Some(realm.function),
            set: None,
        },
    };
    assert!(
        realm
            .heap
            .define(&Local, &mut realm.budget, attrs, key, descriptor.into())
            .unwrap()
    );
    attrs
}

/// A descriptor getter can supply an object-valued length. The array
/// remains untouched if a getter or either conversion throws.
#[test]
fn descriptor_then_length() {
    let mut realm = Realm::new();
    let attrs = value_getter(&mut realm);
    let PropertyKey::String(name) = realm.length else {
        panic!("expected an array length key")
    };
    for throw_at in 0..=3 {
        let mut step = ready(jillclimb_property_definition::define(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            realm.array,
            Value::String(name),
            Value::Object(attrs),
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            ..
        } = step
        else {
            panic!("missing descriptor getter");
        };
        assert_eq!(callee, realm.function);
        assert_eq!(receiver, Value::Object(attrs));
        assert!(args.as_ref().is_empty());
        let replies = [
            Value::Object(realm.argument),
            Value::Number(2.0),
            Value::Number(2.0),
        ];
        for (index, reply) in replies.into_iter().enumerate() {
            let CallStep::Call { resume, .. } = step else {
                panic!("missing callback {index}");
            };
            assert_eq!(realm.length(), 7);
            if index == throw_at {
                step = realm.resume(resume, Err(Value::Null));
                break;
            }
            step = realm.resume(resume, Ok(reply));
        }
        if throw_at == 3 {
            assert_eq!(finish(step), TRUE);
            assert_eq!(realm.length(), 2);
        } else {
            assert_eq!(finish(step), Throw(Value::Null));
            assert_eq!(realm.length(), 7);
        }
    }
}

/// Resuming a guest conversion cannot replenish exhausted fuel, convert a
/// terminal failure into a guest exception or mutate the array.
#[test]
fn exhausted_resume() {
    let mut realm = Realm::new();
    let next = realm.start();
    let step = realm.resume(next, Ok(Value::Number(2.0)));
    let next = realm.call(step, realm.function);
    let Limit::Finite(limit) = realm.budget.policy().limit(Resource::Fuel) else {
        panic!("expected a finite default");
    };
    let remaining = limit
        .checked_sub(realm.budget.used(Resource::Fuel))
        .unwrap();
    realm
        .budget
        .charge(&Local, Resource::Fuel, remaining)
        .unwrap();
    for reply in [Err(Value::Null), Ok(Value::Number(2.0))] {
        let result = ready(jillclimb_property_definition::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            next,
            reply,
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
    }
    assert_eq!(realm.length(), 7);
}

/// An assignment consults the receiver's own descriptor before defining it.
/// A missing trap forwards a fresh, private descriptor to the original method.
#[test]
fn exotic_receiver() {
    let mut r = Realm::new();
    let proxy = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target: r.array,
                    handler: r.argument,
                }),
            },
            None,
        )
        .unwrap();
    let symbol = r.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    let step = jillclimb_property_definition::assign(
        &mut r.heap,
        proxy,
        PropertyKey::Symbol(symbol),
        Value::Null,
    )
    .unwrap();
    let CallStep::Forward {
        callee,
        receiver: Value::Undefined,
        new_target: None,
        args: Source::Own(OwnQuery::Attributes, object, key),
        resume,
    } = step
    else {
        panic!("missing own lookup")
    };
    assert_eq!(
        r.heap.kind(callee).unwrap(),
        ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::GetOwnPropertyDescriptor))
    );
    assert_eq!(object, proxy);
    assert_eq!(key, PropertyKey::Symbol(symbol));
    // An ordinary peer at this position must never receive the write.
    let mut peer = Realm::new();
    let other = peer
        .heap
        .create_object(&Local, &mut peer.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(other, proxy);
    let spent = peer.budget.used(Resource::Fuel);
    let wrong = ready(jillclimb_property_definition::resume(
        &Local,
        &mut peer.budget,
        &mut peer.heap,
        resume,
        Ok(Value::Undefined),
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(peer.budget.used(Resource::Fuel), spent);
    assert!(
        peer.heap
            .own(&Local, &mut peer.budget, other, PropertyKey::Symbol(symbol))
            .unwrap()
            .is_none()
    );
    let step = r.resume(resume, Ok(Value::Undefined));
    let CallStep::Call {
        callee,
        resume,
        args,
        ..
    } = step
    else {
        panic!("missing definition")
    };
    assert_eq!(
        r.heap.kind(callee).unwrap(),
        ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::DefineProperty))
    );
    let [target, key, Value::Object(attributes)] = args.as_ref() else {
        panic!("missing attributes")
    };
    assert_eq!(*target, Value::Object(r.array));
    assert_eq!(*key, Value::Symbol(symbol));
    assert_eq!(r.heap.prototype(*attributes).unwrap(), None);
    assert_eq!(finish(r.resume(resume, Ok(Value::Boolean(true)))), TRUE);
}

/// An array's non-configurable length cannot be reported as read-only
/// unless the trap changed the underlying property. Each false claim
/// produces a fresh intrinsic error without naming the property.
#[test]
fn irreversible_change() {
    let mut r = Realm::new();
    let trap = PropertyKey::String(
        r.heap
            .intern_str(&Local, &mut r.budget, "defineProperty")
            .unwrap(),
    );
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                r.argument,
                trap,
                Descriptor::data(Value::Object(r.function)).into()
            )
            .unwrap()
    );
    let proxy = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target: r.array,
                    handler: r.argument,
                }),
            },
            None,
        )
        .unwrap();
    let update = Partial {
        change: Change::Writable(false),
        ..Partial::default()
    };
    let own_data = |r: &mut Realm, object, key: &[u16], enumerable| {
        let property = r
            .heap
            .own_units(&Local, &mut r.budget, object, key)
            .unwrap()
            .unwrap();
        assert!(property.configurable);
        assert_eq!(property.enumerable, enumerable);
        let Kind::Data {
            value,
            writable: true,
        } = property.kind
        else {
            panic!("expected writable own data property")
        };
        value
    };
    let prototype = r.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap();
    let mut previous = None;
    // The first throw interns the text. Each throw adds an object and its
    // own message property. A real restriction needs no diagnostic.
    for (changed, added) in [(false, 3), (false, 2), (true, 0)] {
        let step = ready(jillclimb_property_definition::partial(
            &Local,
            &mut r.budget,
            &mut r.heap,
            proxy,
            r.length,
            update,
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("missing trap")
        };
        assert_eq!(callee, r.function);
        assert_eq!(receiver, Value::Object(r.argument));
        let [target, key, Value::Object(attrs)] = args.as_ref() else {
            panic!("missing trap arguments")
        };
        assert_eq!(*target, Value::Object(r.array));
        assert_eq!(*key, r.length.value());
        assert_eq!(
            own_data(&mut r, *attrs, &b"writable".map(u16::from), true),
            Value::Boolean(false)
        );
        assert!(
            r.heap
                .own_units(&Local, &mut r.budget, *attrs, &b"value".map(u16::from))
                .unwrap()
                .is_none()
        );
        if changed {
            assert!(
                r.heap
                    .define(&Local, &mut r.budget, r.array, r.length, update)
                    .unwrap()
            );
        }
        let slots = r.heap.slot_count().unwrap();
        let result = finish(r.resume(resume, Ok(Value::Boolean(true))));
        assert_eq!(
            r.heap.kind(r.array).unwrap(),
            ObjectKind::Array {
                length: 7,
                writable: !changed
            }
        );
        if changed {
            assert_eq!(result, TRUE);
        } else {
            let Throw(Value::Object(error)) = result else {
                panic!("expected a guest TypeError, got {result:?}")
            };
            assert_eq!(r.heap.kind(error).unwrap(), ObjectKind::Error);
            assert_eq!(r.heap.prototype(error).unwrap(), Some(prototype));
            assert_eq!(
                r.heap.realm_of(error).unwrap(),
                r.heap.realm_of(prototype).unwrap()
            );
            let Value::String(message) = own_data(&mut r, error, &b"message".map(u16::from), false)
            else {
                panic!("expected a string message")
            };
            assert_eq!(
                r.heap.string(message).unwrap(),
                b"Proxy defineProperty: non-configurable property is still writable".map(u16::from)
            );
            if let Some((first, text)) = previous {
                assert_ne!(error, first);
                assert_eq!(message, text);
            }
            previous = Some((error, message));
        }
        assert_eq!(r.heap.slot_count().unwrap(), slots + added);
    }
}

// Matching array and hook slots cannot redirect the second ArraySetLength conversion.
#[test]
fn length_conversion_stays_on_its_heap() {
    let mut source = Realm::new();
    let mut other = Realm::new();
    let first = source.start();
    let step = source.resume(first, Ok(Value::Number(2.0)));
    let second = source.call(step, source.function);
    assert_eq!(source.array, other.array);
    let fuel = other.budget.used(Resource::Fuel);
    for next in [second, first] {
        for result in [Ok(Value::Number(2.0)), Err(Value::Null)] {
            let rejected = ready(jillclimb_property_definition::resume(
                &Local,
                &mut other.budget,
                &mut other.heap,
                next,
                result,
            ));
            assert_eq!(other.length(), 7);
            assert!(matches!(rejected, Err(Fault::InvalidState)));
            assert_eq!(other.budget.used(Resource::Fuel), fuel);
        }
    }
    assert_eq!(finish(source.resume(second, Ok(Value::Number(2.0)))), TRUE);
    assert_eq!(source.length(), 2);
}

// The descriptor getter itself cannot redirect a length write either.
#[test]
fn descriptor_getter_stays_on_its_heap() {
    let mut source = Realm::new();
    let mut other = Realm::new();
    let attrs = value_getter(&mut source);
    assert_eq!(attrs, value_getter(&mut other));
    let CallStep::Call { resume, .. } = ready(jillclimb_property_definition::define(
        &Local,
        &mut source.budget,
        &mut source.heap,
        source.array,
        source.length.value(),
        Value::Object(attrs),
    ))
    .unwrap() else {
        panic!("missing descriptor getter")
    };
    let fuel = other.budget.used(Resource::Fuel);
    for result in [Ok(Value::Number(3.0)), Err(Value::Null)] {
        let rejected = ready(jillclimb_property_definition::resume(
            &Local,
            &mut other.budget,
            &mut other.heap,
            resume,
            result,
        ));
        assert_eq!(other.length(), 7);
        assert!(matches!(rejected, Err(Fault::InvalidState)));
        assert_eq!(other.budget.used(Resource::Fuel), fuel);
    }
    assert_eq!(finish(source.resume(resume, Ok(Value::Number(3.0)))), TRUE);
    assert_eq!(source.length(), 3);
}
