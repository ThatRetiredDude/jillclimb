//! Atomic error publication and disposal semantics.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bootstrap::initialize;
use jillclimb_error_object::{Aggregate, Details, Diagnostic, suppressed};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn field(heap: &Heap<Local>, budget: &mut Budget, id: ObjectId, name: &str) -> Option<Value> {
    let units: Vec<_> = name.encode_utf16().collect();
    let key = PropertyKey::String(heap.find(&Local, budget, &units).unwrap()?);
    let attr = heap.own(&Local, budget, id, key).unwrap()?;
    assert!(attr.configurable && !attr.enumerable);
    let Kind::Data {
        value,
        writable: true,
    } = attr.kind
    else {
        panic!("expected writable data");
    };
    Some(value)
}

/// Suppressing a throw retains both identities even after the global
/// constructor is replaced. No own message is added by disposal.
#[test]
fn disposal() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let name = heap
        .find(&Local, &mut budget, &b"SuppressedError".map(u16::from))
        .unwrap()
        .unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            global,
            PropertyKey::String(name),
            Partial::value(Value::Null)
        )
        .unwrap()
    );
    let original = Value::Object(global);
    let id = ready(suppressed(
        &Local,
        &mut budget,
        &mut heap,
        original,
        original,
    ))
    .unwrap();
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Error);
    assert_eq!(
        heap.prototype(id).unwrap(),
        Some(heap.intrinsic(Intrinsic::SuppressedErrorPrototype).unwrap())
    );
    assert_eq!(field(&heap, &mut budget, id, "error"), Some(original));
    assert_eq!(field(&heap, &mut budget, id, "suppressed"), Some(original));
    assert_eq!(field(&heap, &mut budget, id, "message"), None);
}

fn setup(policy: &Policy) -> (OwnedHeap<Local>, OwnedBudget, ObjectId) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    (heap, budget, proto)
}

/// A terminal fault at any fuel boundary leaves no partial error, property
/// key or converted string. The exact boundary preserves an undefined cause.
#[test]
fn publication_boundaries() {
    let fields = Details::Cause(Some(Value::Undefined));
    let message = Some(Value::Number(1.25));
    let mut policy = Policy::permissive();
    let (mut heap, mut budget, proto) = setup(&policy);
    let start = budget.used(Resource::Fuel);
    let before = heap.slot_count().unwrap();
    let id = ready(fields.create(&Local, &mut budget, &mut heap, proto, message)).unwrap();
    let end = budget.used(Resource::Fuel);
    assert_eq!(
        field(&heap, &mut budget, id, "cause"),
        Some(Value::Undefined)
    );
    let Some(Value::String(text)) = field(&heap, &mut budget, id, "message") else {
        panic!("missing message");
    };
    assert_eq!(heap.string(text).unwrap(), &b"1.25".map(u16::from));
    for fuel in start..=end {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let (mut heap, mut budget, proto) = setup(&policy);
        let result = ready(fields.create(&Local, &mut budget, &mut heap, proto, message));
        if fuel == end {
            assert!(result.is_ok());
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(heap.slot_count().unwrap(), before);
        }
    }
}

/// Assembling a diagnostic never publishes a string or an error on
/// interrupted work. Retry at each fuel cutoff without bootstrapping again.
#[test]
fn diagnostic_cutoffs() {
    let mut policy = Policy::permissive();
    let mut initial = Budget::new(&policy);
    let template = ready(initialize(&Local, &mut initial)).unwrap();
    let symbol = template.well_known(WellKnownSymbol::Iterator).unwrap();
    let name = template.symbol(symbol).unwrap().unwrap();
    let length = template.string(name).unwrap().len();
    let count = template.slot_count().unwrap();
    for fuel in 0..1024 {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = ready(template.duplicate(&Local, budget.host_setup().budget())).unwrap();
        let message = Diagnostic::Type("[Symbol(");
        match ready(message.with_slice(&Local, &mut budget, &mut heap, name, 0..length, ")]")) {
            Ok(id) => {
                let Some(Value::String(text)) =
                    field(&heap, budget.host_setup().budget(), id, "message")
                else {
                    panic!("missing message")
                };
                assert_eq!(
                    heap.string(text).unwrap(),
                    &b"[Symbol(Symbol.iterator)]".map(u16::from)
                );
                return;
            }
            Err(Fault::Exhausted(Resource::Fuel)) => assert_eq!(heap.slot_count().unwrap(), count),
            error => panic!("unexpected {error:?}"),
        }
    }
    panic!("no successful diagnostic");
}

/// A forged handle that would coincide with the new error must fail
/// before that handle becomes valid.
#[test]
fn invalid_cause() {
    let (mut heap, mut budget, proto) = setup(&Policy::permissive());
    let before = heap.slot_count().unwrap();
    let fields = Details::Cause(Some(Value::Object(ObjectId::new(before))));
    assert!(matches!(
        ready(fields.create(&Local, &mut budget, &mut heap, proto, None)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), before);
}

/// An existing UTF-16 message needs no second string reservation. Both
/// properties keep the same string even at the exact heap memory limit.
#[test]
fn shared_message_at_capacity() {
    let (_, budget, _) = setup(&Policy::default());
    let memory = budget.used(Resource::MemoryBytes);
    let mut units = [0x61; 36];
    units[0] = 0xd800;
    units[1] = 0;
    units[35] = 0xdc00;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(memory));
        let (mut heap, mut budget, proto) = setup(&policy);
        let text = heap.intern(&Local, &mut budget, &units).unwrap();
        let message = Some(Value::String(text));
        let id =
            ready(Details::Cause(message).create(&Local, &mut budget, &mut heap, proto, message))
                .unwrap();
        assert_eq!(heap.prototype(id).unwrap(), Some(proto));
        assert_eq!(field(&heap, &mut budget, id, "message"), message);
        assert_eq!(field(&heap, &mut budget, id, "cause"), message);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert!(matches!(
            ready(heap.reserve(&Local, &mut budget, 0, 1)),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        ));
        assert_eq!(heap.string(text).unwrap(), units);
    }
}

fn with_root(policy: &Policy, root: Intrinsic) -> (OwnedHeap<Local>, OwnedBudget, ObjectId) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 20;
    ready(heap.reserve(&Local, &mut budget, slots, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(root, proto).unwrap();
    (heap, budget, proto)
}

/// An aggregate and its fresh array commit together. Repeated handles
/// retain identity and invalid handles cannot alias uncommitted objects.
#[test]
fn aggregate_boundaries() {
    let mut policy = Policy::permissive();
    let (mut heap, mut budget, proto) = with_root(&policy, Intrinsic::ArrayPrototype);
    let value = Value::Object(proto);
    let fields = Aggregate::new(proto, Some(Value::Number(5.0)), Some(value));
    let items = [value, value, Value::Undefined];
    let before = heap.slot_count().unwrap();
    let start = budget.used(Resource::Fuel);
    let id = ready(fields.create(&Local, &mut budget, &mut heap, &items)).unwrap();
    let end = budget.used(Resource::Fuel);
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Error);
    assert_eq!(field(&heap, &mut budget, id, "cause"), Some(value));
    let Some(Value::Object(list)) = field(&heap, &mut budget, id, "errors") else {
        panic!("expected a fresh errors array")
    };
    assert_eq!(
        heap.kind(list).unwrap(),
        ObjectKind::Array {
            length: 3,
            writable: true
        }
    );
    assert_eq!(heap.prototype(list).unwrap(), Some(proto));
    for (index, item) in (0..3).zip(items) {
        let key = heap
            .find_index(&Local, &mut budget, index)
            .unwrap()
            .unwrap();
        let property = heap
            .own(&Local, &mut budget, list, PropertyKey::String(key))
            .unwrap()
            .unwrap();
        assert!(property.configurable && property.enumerable);
        assert!(matches!(property.kind, Kind::Data { writable: true, value } if value == item));
    }
    let next = heap.slot_count().unwrap();
    let invalid = [Value::Object(ObjectId::new(next))];
    assert!(matches!(
        ready(fields.create(&Local, &mut budget, &mut heap, &invalid)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), next);
    for fuel in start..=end {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let (mut heap, mut budget, _) = with_root(&policy, Intrinsic::ArrayPrototype);
        let result = ready(fields.create(&Local, &mut budget, &mut heap, &items));
        if fuel == end {
            assert!(result.is_ok());
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(heap.slot_count().unwrap(), before);
        }
    }
}

/// A diagnostic and its descriptor are published with the original intrinsic
/// error. Fuel exhaustion at any earlier step leaves no new handle or text.
#[test]
fn diagnostic_boundaries() {
    let detail = "invalid argument";
    for (issue, root) in [
        (Diagnostic::Type(detail), Intrinsic::TypeErrorPrototype),
        (Diagnostic::Range(detail), Intrinsic::RangeErrorPrototype),
        (Diagnostic::Syntax(detail), Intrinsic::SyntaxErrorPrototype),
    ] {
        for mut policy in [Policy::default(), Policy::permissive()] {
            let (mut heap, mut budget, proto) = with_root(&policy, root);
            let before = heap.slot_count().unwrap();
            let start = budget.used(Resource::Fuel);
            let id = ready(issue.create(&Local, &mut budget, &mut heap)).unwrap();
            let end = budget.used(Resource::Fuel);
            assert!(end > start);
            assert_eq!(heap.kind(id).unwrap(), ObjectKind::Error);
            assert_eq!(heap.prototype(id).unwrap(), Some(proto));
            let Some(Value::String(text)) = field(&heap, &mut budget, id, "message") else {
                panic!("missing diagnostic");
            };
            let units: Vec<_> = detail.encode_utf16().collect();
            assert_eq!(heap.string(text).unwrap(), units);
            for fuel in start..=end {
                policy.set(Resource::Fuel, Limit::Finite(fuel));
                let (mut heap, mut budget, _) = with_root(&policy, root);
                let result = ready(issue.create(&Local, &mut budget, &mut heap));
                if fuel == end {
                    assert_eq!(result.unwrap(), id);
                } else {
                    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                    assert_eq!(heap.slot_count().unwrap(), before);
                    let mut inspect = Budget::new(&Policy::permissive());
                    assert!(heap.find(&Local, &mut inspect, &units).unwrap().is_none());
                }
            }
        }
    }
}
