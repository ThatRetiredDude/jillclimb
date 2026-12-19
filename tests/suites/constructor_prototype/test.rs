//! Prototype selection with ordinary, bound and exotic constructors.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_constructor_prototype::{Step, begin};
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
        resume,
    }) = ready(begin(&Local, &mut budget, &mut heap, bound, DEFAULT)).unwrap()
    else {
        panic!("expected constructor getter");
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(bound));
    assert!(args.as_ref().is_empty());
    let mut other = Budget::new(&Policy::default());
    let peer = ready(jillclimb_bootstrap::initialize(&Local, &mut other)).unwrap();
    let before = other.used(Resource::Fuel);
    assert!(matches!(
        resume.finish(&Local, &mut other, &heap, Value::Object(prototype)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), before);
    assert!(matches!(
        ready(begin(&Local, &mut other, &mut heap, bound, DEFAULT)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), before);
    assert!(matches!(
        resume.finish(&Local, &mut other, &peer, Value::Object(prototype)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), before);
    assert_eq!(
        resume
            .finish(&Local, &mut budget, &heap, Value::Null)
            .unwrap(),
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
    let mut batch =
        jillclimb_bootstrap::populate(&Local, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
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
        .create_bound_function(&Local, &mut budget, proxy, Some(proxy), Value::Null, &[])
        .unwrap();
    assert_ne!(expected, heap.intrinsic(DEFAULT).unwrap());
    let realm = jillclimb_constructor_prototype::function_realm(
        &Local,
        &mut budget,
        &heap,
        target,
        jillclimb_constructor_prototype::RealmCheck::Always,
    )
    .unwrap()
    .unwrap();
    assert_eq!(heap.intrinsic_in(realm, DEFAULT).unwrap(), expected);
    for new_target in [proxy, bound] {
        let Step::Invoke(CallStep::Call { resume, .. }) =
            ready(begin(&Local, &mut budget, &mut heap, new_target, DEFAULT)).unwrap()
        else {
            panic!("expected internal Get");
        };
        assert_eq!(
            resume
                .finish(&Local, &mut budget, &heap, Value::Null)
                .unwrap(),
            Some(expected)
        );
        assert_eq!(
            resume
                .finish(&Local, &mut budget, &heap, Value::Object(handler))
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
    let (proxy, revoke) = heap
        .create_revocable_proxy(
            &Local,
            &mut budget,
            ProxyKind::Constructor,
            ProxySlots { target, handler },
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
    let Step::Invoke(CallStep::Call {
        callee,
        args,
        resume: from_bound,
        ..
    }) = ready(begin(&Local, &mut budget, &mut heap, bound, DEFAULT)).unwrap()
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
    let Step::Invoke(CallStep::Call {
        resume: from_proxy, ..
    }) = ready(begin(&Local, &mut budget, &mut heap, proxy, DEFAULT)).unwrap()
    else {
        panic!("expected proxy read");
    };
    heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
    for resume in [from_proxy, from_bound] {
        assert_eq!(
            resume
                .finish(&Local, &mut budget, &heap, Value::Object(handler))
                .unwrap(),
            Some(handler)
        );
        assert_eq!(
            resume
                .finish(&Local, &mut budget, &heap, Value::Undefined)
                .unwrap(),
            None
        );
    }
    assert!(matches!(
        ready(begin(&Local, &mut budget, &mut heap, bare, DEFAULT)).unwrap(),
        Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
}

/// Each hop consumes fuel. A failed attempt to introduce a cycle
/// preserves the whole chain even with unlimited fuel.
#[test]
fn target_chain() {
    for fuel in [Some(0), Some(2049), Some(2050), None] {
        target_chain_with(fuel);
    }
}

fn target_chain_with(fuel: Option<usize>) {
    let mut policy = Policy::permissive();
    let cap = usize::MAX / 2;
    if fuel.is_some() {
        policy.set(Resource::Fuel, Limit::Finite(cap));
    }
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
            .create_bound_function(&Local, &mut budget, proxy, Some(proxy), Value::Null, &[])
            .unwrap();
    }
    let Step::Invoke(CallStep::Call { resume, .. }) =
        ready(begin(&Local, &mut budget, &mut heap, target, DEFAULT)).unwrap()
    else {
        panic!("expected prototype read");
    };
    if let Some(fuel) = fuel {
        let spend = cap - budget.used(Resource::Fuel) - fuel;
        budget.charge(&Local, Resource::Fuel, spend).unwrap();
        let result = resume.finish(&Local, &mut budget, &heap, Value::Null);
        if fuel == 2050 {
            assert_eq!(result.unwrap(), Some(expected));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        }
        return;
    }
    assert!(matches!(
        heap.replace_kind(
            &Local,
            &mut budget,
            target,
            ObjectKind::BoundFunction { target, count: 0 }
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        resume
            .finish(&Local, &mut budget, &heap, Value::Null)
            .unwrap(),
        Some(expected)
    );
}
