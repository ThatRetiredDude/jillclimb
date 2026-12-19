//! Proxy creation, revocation and interrupted publication.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, ProxyMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_programs::Programs;
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, Value};

fn property(
    heap: &Heap<Local>,
    budget: &mut Budget,
    id: ObjectId,
    name: &str,
    mutable: bool,
) -> Value {
    let units: Vec<_> = name.encode_utf16().collect();
    let descriptor = heap.own_units(&Local, budget, id, &units).unwrap().unwrap();
    let Kind::Data { value, writable } = descriptor.kind else {
        panic!("expected data property")
    };
    assert!(descriptor.configurable);
    assert_eq!(descriptor.enumerable, mutable);
    assert_eq!(writable, mutable);
    value
}

/// Proxy creation copies call and construct eligibility without consulting
/// the arguments' properties. Even a revoked proxy may serve as either input.
#[test]
fn eligibility_and_revocation() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let programs = Programs::new();
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    for (name, kind) in [
        (Intrinsic::ObjectPrototype, ProxyKind::Object),
        (Intrinsic::FunctionPrototype, ProxyKind::Function),
        (Intrinsic::Object, ProxyKind::Constructor),
    ] {
        let target = heap.intrinsic(name).unwrap();
        let call = Call {
            receiver: Value::Null,
            new_target: None,
            args: &[Value::Object(target), Value::Object(handler)],
        };
        let BuiltinStep::Throw(Value::Object(error)) = run(jillclimb_proxy_builtin::create(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            ProxyMethod::Constructor,
            call,
        ))
        .unwrap() else {
            panic!("missing constructor error")
        };
        assert_eq!(
            heap.prototype(error).unwrap(),
            Some(heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
        );
        let BuiltinStep::Return(Value::Object(pair)) = run(jillclimb_proxy_builtin::create(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            ProxyMethod::Revocable,
            call,
        ))
        .unwrap() else {
            panic!("missing pair")
        };
        let Value::Object(proxy) = property(&heap, &mut budget, pair, "proxy", true) else {
            panic!("missing proxy")
        };
        let Value::Object(revoke) = property(&heap, &mut budget, pair, "revoke", true) else {
            panic!("missing revoker")
        };
        assert_eq!(
            heap.kind(proxy).unwrap(),
            ObjectKind::Proxy {
                kind,
                slots: Some(ProxySlots { target, handler })
            }
        );
        assert_eq!(
            property(&heap, &mut budget, revoke, "length", false),
            Value::Number(0.0)
        );
        let Value::String(name) = property(&heap, &mut budget, revoke, "name", false) else {
            panic!("missing name")
        };
        assert!(heap.string(name).unwrap().is_empty());
        assert!(
            !jillclimb_constructors::is_constructor(&Local, &mut budget, &heap, &programs, revoke)
                .unwrap()
        );
        heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
        assert_eq!(
            heap.kind(proxy).unwrap().is_callable(),
            kind != ProxyKind::Object
        );
        assert_eq!(
            jillclimb_constructors::is_constructor(&Local, &mut budget, &heap, &programs, proxy)
                .unwrap(),
            kind == ProxyKind::Constructor
        );
        let call = Call {
            receiver: Value::Null,
            new_target: Some(heap.intrinsic(Intrinsic::Proxy).unwrap()),
            args: &[Value::Object(proxy), Value::Object(proxy)],
        };
        let BuiltinStep::Return(Value::Object(outer)) = run(jillclimb_proxy_builtin::create(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            ProxyMethod::Constructor,
            call,
        ))
        .unwrap() else {
            panic!("missing outer proxy")
        };
        assert_eq!(
            heap.kind(outer).unwrap(),
            ObjectKind::Proxy {
                kind,
                slots: Some(ProxySlots {
                    target: proxy,
                    handler: proxy
                })
            }
        );
    }
}

/// Every intermediate fuel cutoff leaves both objects and their metadata
/// unpublished. An out-of-range handler cannot alias the newly created proxy.
#[test]
fn atomic_pair() {
    let programs = Programs::new();
    let setup = |budget: &mut Budget| {
        let mut heap = Heap::new();
        let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 16;
        run(heap.reserve(&Local, budget, count, 32)).unwrap();
        heap.initialize_roots(&Local, budget).unwrap();
        let object = heap
            .create_object(&Local, budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ObjectPrototype, object)
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Prototype));
        let function = heap
            .create_object(&Local, budget, kind, Some(object))
            .unwrap();
        heap.install_intrinsic(Intrinsic::FunctionPrototype, function)
            .unwrap();
        (heap, object, function)
    };
    let mut budget = Budget::new(&Policy::permissive());
    let (mut heap, _, function) = setup(&mut budget);
    let count = heap.slot_count().unwrap();
    let create = |heap: &mut Heap<Local>, budget: &mut Budget, handler| {
        let call = Call {
            receiver: Value::Null,
            new_target: None,
            args: &[Value::Object(function), handler],
        };
        let result = run(jillclimb_proxy_builtin::create(
            &Local,
            budget,
            heap,
            &programs,
            ProxyMethod::Revocable,
            call,
        ));
        if !matches!(result, Ok(BuiltinStep::Return(_))) {
            assert_eq!(heap.slot_count().unwrap(), count);
        }
        result
    };
    assert!(matches!(
        create(&mut heap, &mut budget, Value::Object(ObjectId::new(count))),
        Err(Fault::InvalidState)
    ));
    // No TypeError prototype was installed. Diagnostic creation must fail
    // without publishing a partial object or aliasing the next valid ID.
    assert!(matches!(
        create(&mut heap, &mut budget, Value::Null),
        Err(Fault::InvalidState)
    ));
    for fuel in 0..512 {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let (mut heap, object, target) = setup(budget.host_setup().budget());
        assert_eq!(target, function);
        match create(&mut heap, &mut budget, Value::Object(object)) {
            Ok(BuiltinStep::Return(Value::Object(_))) => return,
            Err(Fault::Exhausted(Resource::Fuel)) => {}
            result => panic!("unexpected {result:?}"),
        }
    }
    panic!("no successful pair");
}
