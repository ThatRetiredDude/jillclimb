#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::Buffers;
use jillclimb_call::ErrorKind;
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_typed_array::{Buffer, TypedArray};
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

fn check(policy: &Policy, run: impl FnOnce(Views<'_, Local>, ObjectId)) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let shape = Buffer::new(16, Some(24)).unwrap();
    let id = ready(buffers.prepare(&Local, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    ready(heap.reserve(&Local, &mut budget, 10, 64)).unwrap();
    let buffer = heap
        .create_object(&Local, &mut budget, ObjectKind::ArrayBuffer(id), None)
        .unwrap();
    run(
        Views {
            host: &Local,
            budget: &mut budget,
            heap: &mut heap,
            buffers: &mut buffers,
            integers: &mut integers,
        },
        buffer,
    );
}

fn object(
    state: &mut Views<'_, Local>,
    buffer: ObjectId,
    element: ElementType,
    length: Option<usize>,
) -> ObjectId {
    let backing = state.inputs().buffer(Value::Object(buffer)).unwrap();
    let view = TypedArray::new(element, backing.shape, 8, length).unwrap();
    state
        .heap
        .create_object(
            &Local,
            state.budget,
            ObjectKind::TypedArray { buffer, view },
            None,
        )
        .unwrap()
}

/// Shrink, regrowth and detachment affect existing aliases immediately.
#[test]
fn fresh_witnesses() {
    check(&Policy::default(), |mut state, b| {
        let bytes = object(&mut state, b, ElementType::Uint8, None);
        let ints = object(&mut state, b, ElementType::Int32, Some(2));
        let zero = Index::At(0);
        state.set(ints, zero, Value::Number(-256.0)).unwrap();
        assert_eq!(
            ready(state.get(bytes, Index::At(1))).unwrap(),
            Some(Value::Number(255.0))
        );
        state.set(bytes, zero, Value::Number(260.0)).unwrap();
        assert_eq!(
            ready(state.get(ints, zero)).unwrap(),
            Some(Value::Number(-252.0))
        );
        let backing = state.indexed(bytes).unwrap().backing;
        ready(state.buffers.resize(
            &Local,
            state.budget,
            backing.id,
            backing.shape.resized(14).unwrap(),
        ))
        .unwrap();
        assert!(!state.has(ints, zero).unwrap());
        assert_eq!(ready(state.get(ints, zero)).unwrap(), None);
        assert!(state.has(bytes, Index::At(5)).unwrap());
        assert!(!state.has(bytes, Index::At(6)).unwrap());
        ready(state.buffers.resize(
            &Local,
            state.budget,
            backing.id,
            backing.shape.resized(24).unwrap(),
        ))
        .unwrap();
        assert!(state.has(ints, zero).unwrap());
        assert!(state.has(bytes, Index::At(15)).unwrap());
        state
            .buffers
            .detach(&Local, state.budget, backing.id)
            .unwrap();
        assert!(!state.has(bytes, zero).unwrap());
        assert_eq!(ready(state.get(ints, zero)).unwrap(), None);
    });
}

/// Missing elements are converted on direct Set, but rejected before conversion on Define.
#[test]
fn missing_elements() {
    for policy in [Policy::default(), Policy::permissive()] {
        check(&policy, |mut state, b| {
            let big = object(&mut state, b, ElementType::BigInt64, None);
            let n = Value::Number(1.0);
            for index in [Index::Invalid, Index::At(1), Index::At(usize::MAX)] {
                assert!(!state.has(big, index).unwrap());
                assert_eq!(ready(state.get(big, index)).unwrap(), None);
                assert!(matches!(
                    state.set(big, index, n),
                    Err(Failure::Guest(ErrorKind::Type))
                ));
                assert!(!state.define(big, index, Partial::value(n)).unwrap());
            }
        });
    }
}

/// Contradictory attributes and accessors cannot replace a typed element.
#[test]
fn descriptors() {
    check(&Policy::default(), |mut state, b| {
        let a = object(&mut state, b, ElementType::Int8, None);
        let index = Index::At(0);
        let value = Partial::value(Value::Number(255.0));
        for partial in [
            Partial {
                configurable: Some(false),
                ..value
            },
            Partial {
                enumerable: Some(false),
                ..value
            },
            Partial {
                change: Change::Accessor {
                    get: None,
                    set: None,
                },
                ..value
            },
            Partial {
                change: Change::Data {
                    value: None,
                    writable: Some(false),
                },
                ..value
            },
        ] {
            assert!(!state.define(a, index, partial).unwrap());
        }
        assert!(state.define(a, index, Partial::default()).unwrap());
        assert!(state.define(a, index, value).unwrap());
        assert_eq!(
            ready(state.get(a, index)).unwrap(),
            Some(Value::Number(-1.0))
        );
    });
}

/// A large decimal write uses no temporary heap integer. Signed and unsigned
/// reads of the same bytes produce distinct, interned integers.
#[test]
fn bigint_aliases() {
    check(&Policy::default(), |mut state, b| {
        let signed = object(&mut state, b, ElementType::BigInt64, None);
        let unsigned = object(&mut state, b, ElementType::BigUint64, None);
        let key = Index::At(0);
        let text = state
            .heap
            .intern_str(&Local, state.budget, "-18446744073709551617")
            .unwrap();
        let before = state.budget.used(Resource::MemoryBytes);
        state.set(signed, key, Value::String(text)).unwrap();
        assert_eq!(state.budget.used(Resource::MemoryBytes), before);
        let negative = ready(
            state
                .integers
                .intern64(&Local, state.budget, u64::MAX, true),
        )
        .unwrap();
        let positive = ready(
            state
                .integers
                .intern64(&Local, state.budget, u64::MAX, false),
        )
        .unwrap();
        assert_ne!(negative, positive);
        assert_eq!(
            ready(state.get(signed, key)).unwrap(),
            Some(Value::BigInt(negative))
        );
        assert_eq!(
            ready(state.get(unsigned, key)).unwrap(),
            Some(Value::BigInt(positive))
        );
    });
}

/// Immutable definitions require exact `SameValue`, including the sign
/// of zero. The signed and unsigned views agree only on their bits.
#[test]
fn immutable_descriptors() {
    for policy in [Policy::default(), Policy::permissive()] {
        check(&policy, |mut state, b| {
            let float = object(&mut state, b, ElementType::Float64, None);
            let index = Index::At(0);
            state.set(float, index, Value::Number(-0.0)).unwrap();
            let src = state.indexed(float).unwrap().backing;
            let shape = Buffer::immutable(16).unwrap();
            let backing = ready(state.buffers.prepare(&Local, state.budget, shape))
                .unwrap()
                .commit_transfer(src.id, jillclimb_typed_array::Transfer::Immutable)
                .unwrap();
            let buffer = state
                .heap
                .create_object(&Local, state.budget, ObjectKind::ArrayBuffer(backing), None)
                .unwrap();
            let id = object(&mut state, buffer, ElementType::Float64, None);
            let same = Partial::value(Value::Number(-0.0));
            assert!(state.define(id, index, same).unwrap());
            for invalid in [
                Partial {
                    configurable: Some(true),
                    ..same
                },
                Partial {
                    enumerable: Some(false),
                    ..same
                },
                Partial::value(Value::Number(0.0)),
                Partial::value(Value::Object(b)),
            ] {
                assert!(!state.define(id, index, invalid).unwrap());
            }
            let signed = object(&mut state, buffer, ElementType::BigInt64, None);
            let unsigned = object(&mut state, buffer, ElementType::BigUint64, None);
            let value = ready(state.get(signed, index)).unwrap().unwrap();
            let before = state.budget.used(Resource::MemoryBytes);
            assert!(state.define(signed, index, Partial::value(value)).unwrap());
            assert!(
                !state
                    .define(unsigned, index, Partial::value(value))
                    .unwrap()
            );
            assert_eq!(state.budget.used(Resource::MemoryBytes), before);
            assert!(matches!(
                state.set(id, index, Value::Null),
                Err(Failure::Guest(ErrorKind::Type))
            ));
        });
    }
}
