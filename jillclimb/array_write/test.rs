#![forbid(unsafe_code)]
#![cfg(test)]

use array_write::{Set, define, delete, set, set_length};
use call::ErrorKind;
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Builtin};
use length::Length;
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

const REJECT: Set = Set::Error(ErrorKind::Type);

fn data(desc: Option<Descriptor>, configurable: bool) -> Value {
    let desc = desc.unwrap();
    assert_eq!(desc.configurable, configurable);
    assert!(desc.enumerable);
    let Kind::Data {
        value,
        writable: true,
    } = desc.kind
    else {
        panic!("unexpected descriptor {desc:?}")
    };
    value
}

fn fixture(kind: ObjectKind) -> (Heap<Local>, Budget, ObjectId) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let object = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    (heap, budget, object)
}

/// Only Set observes an inherited setter. Define creates an own property,
/// even over an inherited accessor, and delete reveals the prototype again.
#[test]
fn inherited_setter() {
    let (mut heap, mut budget, parent) = fixture(ObjectKind::Ordinary);
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let callable = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::Of)),
            None,
        )
        .unwrap();
    let setter = Descriptor {
        configurable: false,
        enumerable: false,
        kind: Kind::Accessor {
            get: None,
            set: Some(callable),
        },
    };
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 12).unwrap());
    let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    for k in [key, length] {
        assert!(
            heap.define(&Local, &mut budget, parent, k, setter.into())
                .unwrap()
        );
    }
    let value = Value::Number(2.0);
    assert_eq!(
        ready(set(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap(),
        Set::Setter(callable)
    );
    assert_eq!(
        ready(set_length(&Local, &mut budget, &mut heap, obj, Length::MAX)).unwrap(),
        Set::Setter(callable)
    );
    assert!(delete(&Local, &mut budget, &mut heap, obj, 12).unwrap());
    assert!(ready(define(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap());
    assert_eq!(
        data(heap.own(&Local, &mut budget, obj, key).unwrap(), true),
        value
    );
    assert!(delete(&Local, &mut budget, &mut heap, obj, 12).unwrap());
    assert!(!delete(&Local, &mut budget, &mut heap, parent, 12).unwrap());
    heap.prevent_extensions(&Local, &mut budget, obj).unwrap();
    assert_eq!(
        ready(set(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap(),
        Set::Setter(callable)
    );
    assert!(!ready(define(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap());
}

/// A String's implicit own index cannot be deleted or written. The same
/// inherited index prevents assignment but permits own definition.
#[test]
fn virtual_indices() {
    let (mut heap, mut budget, _) = fixture(ObjectKind::Ordinary);
    let text = heap
        .intern_str(&Local, &mut budget, "0123456789abc")
        .unwrap();
    let string = heap
        .create_object(&Local, &mut budget, ObjectKind::String(text), None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(string))
        .unwrap();
    for i in [1, 11] {
        assert!(!delete(&Local, &mut budget, &mut heap, string, i).unwrap());
        assert!(delete(&Local, &mut budget, &mut heap, child, i).unwrap());
        assert!(
            !ready(define(
                &Local,
                &mut budget,
                &mut heap,
                string,
                i,
                Value::Null
            ))
            .unwrap()
        );
        for obj in [string, child] {
            assert_eq!(
                ready(set(&Local, &mut budget, &mut heap, obj, i, Value::Null)).unwrap(),
                REJECT
            );
        }
        if i == 11 {
            assert!(heap.find_index(&Local, &mut budget, 11).unwrap().is_none());
        }
        assert!(
            ready(define(
                &Local,
                &mut budget,
                &mut heap,
                child,
                i,
                Value::Null
            ))
            .unwrap()
        );
    }
    assert_eq!(
        ready(set_length(
            &Local,
            &mut budget,
            &mut heap,
            child,
            Length::MAX
        ))
        .unwrap(),
        REJECT
    );
}

/// Length writeability precedes range checking and applies only to true
/// Array indices. Larger keys are ordinary properties.
#[test]
fn length_bounds() {
    let kind = ObjectKind::Array {
        length: 100,
        writable: false,
    };
    let (mut heap, mut budget, frozen) = fixture(kind);
    for len in [Length::new(100).unwrap(), Length::MAX] {
        assert_eq!(
            ready(set_length(&Local, &mut budget, &mut heap, frozen, len)).unwrap(),
            REJECT
        );
    }
    for i in [100, 4_294_967_294] {
        assert_eq!(
            ready(set(&Local, &mut budget, &mut heap, frozen, i, Value::Null)).unwrap(),
            REJECT
        );
        assert!(
            !ready(define(
                &Local,
                &mut budget,
                &mut heap,
                frozen,
                i,
                Value::Null
            ))
            .unwrap()
        );
        assert!(
            heap.find_index(&Local, &mut budget, u32::try_from(i).unwrap())
                .unwrap()
                .is_none()
        );
    }
    for i in [99, 4_294_967_295, Length::MAX.get()] {
        assert!(
            ready(define(
                &Local,
                &mut budget,
                &mut heap,
                frozen,
                i,
                Value::Null
            ))
            .unwrap()
        );
    }
    assert_eq!(heap.kind(frozen).unwrap(), kind);
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(
        ready(set_length(&Local, &mut budget, &mut heap, obj, Length::MAX)).unwrap(),
        Set::Written
    );
    assert_eq!(
        data(
            heap.own_units(&Local, &mut budget, obj, &b"length".map(u16::from))
                .unwrap(),
            true
        ),
        Value::Number(Length::MAX.number())
    );
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    assert_eq!(
        ready(set_length(
            &Local,
            &mut budget,
            &mut heap,
            array,
            Length::MAX
        ))
        .unwrap(),
        Set::Error(ErrorKind::Range)
    );
}

/// A failed shrink removes higher indices but stops at the first
/// non-configurable property, even without an interned length key.
#[test]
fn partial_truncation() {
    let (mut heap, mut budget, array) = fixture(ObjectKind::Array {
        length: 0,
        writable: true,
    });
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 20).unwrap());
    let mut fixed = Descriptor::data(Value::Null);
    fixed.configurable = false;
    assert!(
        heap.define(&Local, &mut budget, array, key, fixed.into())
            .unwrap()
    );
    assert!(
        ready(define(
            &Local,
            &mut budget,
            &mut heap,
            array,
            25,
            Value::Null
        ))
        .unwrap()
    );
    assert!(matches!(
        heap.batch().set_array_length(&Local, &mut budget, array, 0),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        ready(set_length(
            &Local,
            &mut budget,
            &mut heap,
            array,
            Length::new(0).unwrap()
        ))
        .unwrap(),
        REJECT
    );
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 21,
            writable: true
        }
    );
    assert_eq!(
        data(heap.own(&Local, &mut budget, array, key).unwrap(), false),
        Value::Null
    );
    assert!(
        heap.own_units(&Local, &mut budget, array, &b"25".map(u16::from))
            .unwrap()
            .is_none()
    );
    assert!(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Exhaustion at every fuel boundary of a sparse extension publishes
/// neither the new name nor its property. Both presets allow a clean retry.
#[test]
fn atomic_extension() {
    let initial = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut inspect, array) = fixture(initial);
        let mut success = false;
        for fuel in 0..256 {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut limited = Budget::new(&policy);
            let result = ready(set(
                &Local,
                &mut limited,
                &mut heap,
                array,
                12_345,
                Value::Null,
            ));
            assert_eq!(limited.used(Resource::HostOperations), 0);
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.kind(array).unwrap(), initial);
                    assert!(
                        heap.find_index(&Local, &mut inspect, 12_345)
                            .unwrap()
                            .is_none()
                    );
                }
                Ok(Set::Written) => {
                    assert_eq!(limited.used(Resource::Fuel), fuel);
                    assert_eq!(
                        heap.kind(array).unwrap(),
                        ObjectKind::Array {
                            length: 12_346,
                            writable: true
                        }
                    );
                    assert_eq!(
                        data(
                            heap.own_units(&Local, &mut inspect, array, &b"12345".map(u16::from))
                                .unwrap(),
                            true
                        ),
                        Value::Null
                    );
                    success = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(success);
    }
}
