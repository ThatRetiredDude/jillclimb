//! Prototype selection with ordinary, bound and exotic constructors.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_constructor_prototype::{Step, begin, finish};
use jillclimb_heap::{ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

const DEFAULT: Intrinsic = Intrinsic::StringPrototype;

/// A data value wins immediately. An inherited accessor receives the
/// constructor, even if another object owns the descriptor.
#[test]
fn ordinary() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let function = heap.intrinsic(Intrinsic::Object).unwrap();
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    assert!(matches!(
        ready(begin(&Local, &mut budget, &mut heap, function, DEFAULT)).unwrap(),
        Step::Ready(id) if id == prototype
    ));
    ready(heap.reserve(&Local, &mut budget, 4, 0)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let bound = heap
        .create_bound_function(
            &Local,
            &mut budget,
            function,
            Some(parent),
            Value::Null,
            &[],
        )
        .unwrap();
    let name = heap
        .find(&Local, &mut budget, &b"prototype".map(u16::from))
        .unwrap()
        .unwrap();
    let descriptor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(function),
            set: None,
        },
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::String(name),
            descriptor.into()
        )
        .unwrap()
    );
    let Step::Invoke(CallStep::Call {
        callee,
        args,
        receiver,
        ..
    }) = ready(begin(&Local, &mut budget, &mut heap, bound, DEFAULT)).unwrap()
    else {
        panic!("expected constructor getter");
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(bound));
    assert!(args.as_ref().is_empty());
    assert_eq!(
        finish(&Local, &mut budget, &heap, bound, Value::Null, DEFAULT).unwrap(),
        Some(heap.intrinsic(DEFAULT).unwrap())
    );
}

/// `GetFunctionRealm` follows the original constructor through foreign
/// proxies and bound functions, even when their allocation realms differ.
#[test]
fn foreign_target() {
    use core::num::NonZeroU32;
    use jillclimb_value::RealmId;

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let mut batch = heap.batch();
    jillclimb_bootstrap::populate(&Local, &mut budget, &mut batch, NonZeroU32::MIN).unwrap();
    let target = batch.intrinsic(Intrinsic::Object).unwrap();
    let expected = batch.intrinsic(DEFAULT).unwrap();
    batch.enter_realm(RealmId::PRIMARY).unwrap();
    batch.commit();
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Constructor,
                slots: Some(ProxySlots { target, handler }),
            },
            None,
        )
        .unwrap();
    let bound = heap
        .create_bound_function(&Local, &mut budget, proxy, None, Value::Null, &[])
        .unwrap();
    assert_ne!(expected, heap.intrinsic(DEFAULT).unwrap());
    for new_target in [target, proxy, bound] {
        assert_eq!(
            finish(&Local, &mut budget, &heap, new_target, Value::Null, DEFAULT).unwrap(),
            Some(expected)
        );
        assert_eq!(
            finish(
                &Local,
                &mut budget,
                &heap,
                new_target,
                Value::Object(handler),
                DEFAULT
            )
            .unwrap(),
            Some(handler)
        );
    }
}

/// Revocation during the property read matters only for non-object
/// results, even if a bound constructor hides the revoked proxy.
#[test]
fn revocation() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 6, 0)).unwrap();
    let target = heap.intrinsic(Intrinsic::Object).unwrap();
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Constructor,
                slots: Some(ProxySlots { target, handler }),
            },
            None,
        )
        .unwrap();
    let revoke = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::ProxyRevoker(Some(proxy)),
            None,
        )
        .unwrap();
    let bound = heap
        .create_bound_function(&Local, &mut budget, proxy, Some(proxy), Value::Null, &[])
        .unwrap();
    let bare = heap
        .create_bound_function(&Local, &mut budget, proxy, None, Value::Null, &[])
        .unwrap();
    let original = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let key = heap
        .find(&Local, &mut budget, &b"prototype".map(u16::from))
        .unwrap()
        .unwrap();
    let Step::Invoke(CallStep::Call { callee, args, .. }) =
        ready(begin(&Local, &mut budget, &mut heap, bound, DEFAULT)).unwrap()
    else {
        panic!("expected internal Get");
    };
    assert_eq!(callee, original);
    assert_eq!(
        args.as_ref(),
        [
            Value::Object(proxy),
            Value::String(key),
            Value::Object(bound)
        ]
    );
    heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
    for constructor in [proxy, bound] {
        assert_eq!(
            finish(
                &Local,
                &mut budget,
                &heap,
                constructor,
                Value::Object(handler),
                DEFAULT
            )
            .unwrap(),
            Some(handler)
        );
        assert_eq!(
            finish(
                &Local,
                &mut budget,
                &heap,
                constructor,
                Value::Undefined,
                DEFAULT
            )
            .unwrap(),
            None
        );
    }
    assert!(matches!(
        ready(begin(&Local, &mut budget, &mut heap, bare, DEFAULT)).unwrap(),
        Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
}

/// Each hop consumes fuel, including when a malformed chain refers
/// back to itself. Unlimited fuel cannot bypass the ordering check.
#[test]
fn target_chain() {
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut target = heap.intrinsic(Intrinsic::Object).unwrap();
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let expected = heap.intrinsic(DEFAULT).unwrap();
    ready(heap.reserve(&Local, &mut budget, 3072, 0)).unwrap();
    for _ in 0..1024 {
        let proxy = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Proxy {
                    kind: ProxyKind::Constructor,
                    slots: Some(ProxySlots { target, handler }),
                },
                None,
            )
            .unwrap();
        target = heap
            .create_bound_function(&Local, &mut budget, proxy, None, Value::Null, &[])
            .unwrap();
    }
    for fuel in [0, 2049, 2050] {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut constrained = Budget::new(&policy);
        let result = finish(
            &Local,
            &mut constrained,
            &heap,
            target,
            Value::Null,
            DEFAULT,
        );
        if fuel == 2050 {
            assert_eq!(result.unwrap(), Some(expected));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        }
    }
    heap.set_kind(target, ObjectKind::BoundFunction { target, count: 0 })
        .unwrap();
    assert!(matches!(
        finish(&Local, &mut budget, &heap, target, Value::Null, DEFAULT),
        Err(Fault::InvalidState)
    ));
}
