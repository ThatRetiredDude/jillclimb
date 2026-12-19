#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{
    FunctionHome, Heap, Integrity, ObjectKind, PrivateDeclaration, PrivateElement,
    PrivateFunctions, PrivateSet,
};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PrivateId, PropertyKey, StringId, SymbolId, Value};

/// Instance brands are neither inherited nor enumerable. Ordinary integrity
/// controls do not change the mutability or installation of private fields.
#[test]
fn identity_and_integrity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 9, 2)).unwrap();
        let base = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let child = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(base))
            .unwrap();
        let spelling = heap.intern(&host, &mut budget, &[35, 120]).unwrap();
        let symbol = heap
            .create_symbol(&host, &mut budget, Some(spelling))
            .unwrap();
        let name = PrivateId::new(symbol.index()).unwrap();
        for key in [PropertyKey::String(spelling), PropertyKey::Symbol(symbol)] {
            assert!(
                heap.define(&host, &mut budget, base, key, Partial::value(Value::Null))
                    .unwrap()
            );
        }

        heap.set_integrity(&host, &mut budget, base, Integrity::Frozen)
            .unwrap();
        let slot = heap.slot_count().unwrap();
        let first = PrivateElement::Field(Value::Boolean(true));
        assert!(
            heap.add_private_field(&host, &mut budget, base, name, Value::Boolean(true))
                .unwrap()
        );
        assert!(
            !heap
                .add_private_field(&host, &mut budget, base, name, Value::Undefined)
                .unwrap()
        );
        assert_eq!(
            heap.private(&host, &mut budget, base, name).unwrap(),
            Some(first)
        );
        assert_eq!(heap.private(&host, &mut budget, child, name).unwrap(), None);
        assert_eq!(
            heap.set_private(&host, &mut budget, child, name, Value::Null)
                .unwrap(),
            PrivateSet::Reject
        );
        assert!(
            heap.add_private_field(&host, &mut budget, child, name, Value::Boolean(true))
                .unwrap()
        );
        assert_eq!(
            heap.set_private(&host, &mut budget, base, name, Value::Object(child))
                .unwrap(),
            PrivateSet::Written
        );
        assert_eq!(
            heap.private(&host, &mut budget, child, name).unwrap(),
            Some(first)
        );
        assert!(
            heap.test_integrity(&host, &mut budget, base, Integrity::Frozen)
                .unwrap()
        );
        assert_eq!(heap.own_key_count(&host, &mut budget, base).unwrap(), 2);
        assert_eq!(heap.own_key_count(&host, &mut budget, child).unwrap(), 0);
        for value in [
            Value::String(StringId::new(slot)),
            Value::Symbol(SymbolId::new(slot)),
            Value::Object(ObjectId::new(slot)),
        ] {
            assert!(matches!(heap.check_value(value), Err(Fault::InvalidState)));
        }
    }
}

/// A private method rejects writes. An accessor schedules only its setter.
/// Malformed handles fail before installation or a later write.
#[test]
fn methods_and_accessors() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 13, 9)).unwrap();
    let (id, _) = class(&mut heap, &mut budget);
    let name = PrivateId::new(1).unwrap();
    assert_eq!(PrivateFunctions::accessors(None, None), None);
    assert_eq!(PrivateFunctions::accessors(Some(id), Some(id)), None);
    assert!(matches!(
        heap.add_private_field(
            &host,
            &mut budget,
            id,
            name,
            Value::Object(ObjectId::new(3))
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), 4);
    let mut install = |n, declaration: fn(ObjectId) -> PrivateDeclaration| {
        let mut batch = heap.batch();
        let method = batch
            .create_object(&host, &mut budget, guest(n), None)
            .unwrap();
        batch.set_home(method, FunctionHome::Method(id)).unwrap();
        assert!(
            batch
                .define_private_method(
                    &host,
                    &mut budget,
                    id,
                    PrivateId::new(n).unwrap(),
                    declaration(method),
                    true
                )
                .unwrap()
        );
        method
    };
    let method = install(1, PrivateDeclaration::Method);
    let get = install(2, PrivateDeclaration::Get);
    let set = install(3, PrivateDeclaration::Set);
    let pair_get = install(4, PrivateDeclaration::Get);
    let pair_set = install(4, PrivateDeclaration::Set);
    let method = PrivateFunctions::Single(PrivateDeclaration::Method(method));
    for (key, functions, result) in [
        (1, method, PrivateSet::Reject),
        (
            2,
            PrivateFunctions::accessors(Some(get), None).unwrap(),
            PrivateSet::Reject,
        ),
        (
            3,
            PrivateFunctions::accessors(None, Some(set)).unwrap(),
            PrivateSet::Setter(set),
        ),
        (
            4,
            PrivateFunctions::accessors(Some(pair_get), Some(pair_set)).unwrap(),
            PrivateSet::Setter(pair_set),
        ),
    ] {
        let key = PrivateId::new(key).unwrap();
        assert_eq!(
            heap.set_private(&host, &mut budget, id, key, Value::Number(1.0))
                .unwrap(),
            result
        );
        assert_eq!(
            heap.private(&host, &mut budget, id, key).unwrap(),
            Some(PrivateElement::Functions(functions))
        );
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(4));
    assert!(matches!(
        heap.private(&host, &mut Budget::new(&policy), id, name),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    policy.set(Resource::Fuel, Limit::Finite(5));
    assert_eq!(
        heap.private(&host, &mut Budget::new(&policy), id, name)
            .unwrap(),
        Some(PrivateElement::Functions(method))
    );
}

fn guest(function: u32) -> ObjectKind {
    ObjectKind::Function {
        program: 0,
        function,
        environment: 1,
        home: None,
    }
}

fn class(heap: &mut Heap<Local>, budget: &mut Budget) -> (ObjectId, ObjectId) {
    let mut batch = heap.batch();
    let class = batch.create_object(&Local, budget, guest(0), None).unwrap();
    let prototype = batch
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = batch.intern_str(&Local, budget, "prototype").unwrap();
    let descriptor = Descriptor {
        configurable: false,
        enumerable: false,
        kind: Kind::Data {
            value: Value::Object(prototype),
            writable: false,
        },
    };
    assert!(
        batch
            .define(
                &Local,
                budget,
                class,
                PropertyKey::String(key),
                descriptor.into()
            )
            .unwrap()
    );
    batch.set_home(class, FunctionHome::Class).unwrap();
    batch.commit();
    (class, prototype)
}

/// Accessor halves are collected once. A rejected or conflicting
/// declaration never publishes its function or changes the old pair.
#[test]
fn method_registration() {
    let host = Local;
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&host, &mut budget, 14, 9)).unwrap();
    let (class, prototype) = class(&mut heap, &mut budget);
    let name = PrivateId::new(1).unwrap();
    let mut get = None;
    let mut set = None;
    for (function, is_static, getter, valid) in [
        (1, true, false, true),
        (2, true, false, false),
        (3, false, true, false),
        (4, true, true, true),
        (5, true, true, false),
    ] {
        let mut batch = heap.batch();
        let id = batch
            .create_object(&host, &mut budget, guest(function), None)
            .unwrap();
        batch
            .set_home(
                id,
                FunctionHome::Method(if is_static { class } else { prototype }),
            )
            .unwrap();
        let element = if getter {
            PrivateDeclaration::Get(id)
        } else {
            PrivateDeclaration::Set(id)
        };
        assert_eq!(
            batch
                .define_private_method(&host, &mut budget, class, name, element, is_static)
                .unwrap(),
            valid
        );
        if valid {
            if getter {
                get = Some(id);
            } else {
                set = Some(id);
            }
        } else {
            assert!(matches!(heap.kind(id), Err(Fault::InvalidState)));
        }
        assert_eq!(
            heap.private(&host, &mut budget, class, name).unwrap(),
            Some(PrivateElement::Functions(
                PrivateFunctions::accessors(get, set).unwrap()
            ))
        );
    }
    let method = get.unwrap();
    let untouched = PrivateId::new(2).unwrap();
    {
        let invalid = PrivateDeclaration::Method(method);
        assert!(matches!(
            heap.batch()
                .define_private_method(&host, &mut budget, class, untouched, invalid, true),
            Err(Fault::InvalidState)
        ));
    }
    for kind in [
        ObjectKind::Ordinary,
        guest(0),
        guest(1),
        ObjectKind::Function {
            program: 0,
            function: 1,
            environment: 1,
            home: Some(class),
        },
        ObjectKind::Function {
            program: 1,
            function: 2,
            environment: 1,
            home: Some(prototype),
        },
        ObjectKind::Function {
            program: 0,
            function: 2,
            environment: 0,
            home: Some(prototype),
        },
    ] {
        let mut batch = heap.batch();
        let mut kind = kind;
        let target = if let ObjectKind::Function { home, .. } = &mut kind {
            home.take()
        } else {
            None
        };
        let id = batch.create_object(&host, &mut budget, kind, None).unwrap();
        if let Some(target) = target {
            batch.set_home(id, FunctionHome::Method(target)).unwrap();
        }
        assert!(matches!(
            batch.define_private_method(
                &host,
                &mut budget,
                class,
                untouched,
                PrivateDeclaration::Method(id),
                false
            ),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(heap.kind(id), Err(Fault::InvalidState)));
    }
    assert_eq!(
        heap.private(&host, &mut budget, class, untouched).unwrap(),
        None
    );
}

/// Instance metadata does not brand the constructor. Two receivers
/// get the same method functions, including a returned class object.
#[test]
fn instance_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 14, 9)).unwrap();
        let (class, prototype) = class(&mut heap, &mut budget);
        let receiver = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.set_integrity(&host, &mut budget, receiver, Integrity::Frozen)
            .unwrap();
        let name = |n| PrivateId::new(n).unwrap();
        let mut handles = Vec::new();
        for function in 1..=4 {
            let mut batch = heap.batch();
            let id = batch
                .create_object(&host, &mut budget, guest(function), None)
                .unwrap();
            let (key, element, is_static) = match function {
                1 => (name(1), PrivateDeclaration::Get(id), false),
                2 => (name(2), PrivateDeclaration::Method(id), false),
                3 => (name(3), PrivateDeclaration::Method(id), true),
                _ => (name(1), PrivateDeclaration::Set(id), false),
            };
            batch
                .set_home(
                    id,
                    FunctionHome::Method(if is_static { class } else { prototype }),
                )
                .unwrap();
            assert!(
                batch
                    .define_private_method(&host, &mut budget, class, key, element, is_static)
                    .unwrap()
            );
            handles.push(id);
        }
        assert_eq!(
            heap.private(&host, &mut budget, class, name(1)).unwrap(),
            None
        );
        assert_eq!(
            heap.private(&host, &mut budget, class, name(2)).unwrap(),
            None
        );
        assert_eq!(
            heap.private(&host, &mut budget, class, name(3)).unwrap(),
            Some(PrivateElement::Functions(PrivateFunctions::Single(
                PrivateDeclaration::Method(handles[2])
            )))
        );
        for (object, public_keys) in [(class, 1), (receiver, 0)] {
            assert!(ready(heap.add_instance_methods(&host, &mut budget, class, object)).unwrap());
            let count = heap.slot_count().unwrap();
            assert!(!ready(heap.add_instance_methods(&host, &mut budget, class, object)).unwrap());
            assert_eq!(heap.slot_count().unwrap(), count);
            assert_eq!(
                heap.own_key_count(&host, &mut budget, object).unwrap(),
                public_keys
            );
            assert_eq!(
                heap.private(&host, &mut budget, object, name(1)).unwrap(),
                Some(PrivateElement::Functions(
                    PrivateFunctions::accessors(Some(handles[0]), Some(handles[3])).unwrap()
                ))
            );
            assert_eq!(
                heap.private(&host, &mut budget, object, name(2)).unwrap(),
                Some(PrivateElement::Functions(PrivateFunctions::Single(
                    PrivateDeclaration::Method(handles[1])
                )))
            );
            assert_eq!(
                heap.set_private(&host, &mut budget, object, name(1), Value::Null)
                    .unwrap(),
                PrivateSet::Setter(handles[3])
            );
        }
        assert_eq!(
            heap.private(&host, &mut budget, receiver, name(3)).unwrap(),
            None
        );
        assert!(
            heap.test_integrity(&host, &mut budget, receiver, Integrity::Frozen)
                .unwrap()
        );
    }
}
