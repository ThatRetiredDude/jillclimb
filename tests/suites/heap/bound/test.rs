#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, FunctionMethod};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_value::{ObjectId, Value};

const CALLABLE: ObjectKind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));

/// Bound receivers and arguments preserve negative zero and identity,
/// occupy private slots and remain stable when the heap grows.
#[test]
fn captured_values() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 5, 0)).unwrap();
    let target = heap
        .create_object(&Local, &mut budget, CALLABLE, None)
        .unwrap();
    let receiver = Value::Number(-0.0);
    let values = [Value::Null, Value::Object(target)];
    let id = heap
        .create_bound_function(&Local, &mut budget, target, None, receiver, &values)
        .unwrap();
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::BoundFunction { target, count: 2 }
    );
    assert!(heap.kind(id).unwrap().is_callable());
    ready(heap.reserve(&Local, &mut budget, 128, 0)).unwrap();
    for (index, value) in [(0, receiver), (1, values[0]), (2, values[1])] {
        assert!(heap.bound_argument(id, index).unwrap().same_value(value));
        assert!(matches!(
            heap.kind(ObjectId::new(id.index() + 1 + index)),
            Err(Fault::InvalidState)
        ));
    }
    for (object, index) in [(id, 3), (id, u32::MAX), (target, 0)] {
        assert!(matches!(
            heap.bound_argument(object, index),
            Err(Fault::InvalidState)
        ));
    }
}

/// Stale arguments cannot refer to the new object. Insufficient space
/// partway through publication leaves the same slot available for retry.
#[test]
fn failed_binding() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
        let target = heap
            .create_object(&Local, &mut budget, CALLABLE, None)
            .unwrap();
        let next = ObjectId::new(target.index() + 1);
        assert!(matches!(
            heap.create_bound_function(&Local, &mut budget, target, None, Value::Object(next), &[]),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.create_bound_function(
                &Local,
                &mut budget,
                target,
                None,
                Value::Null,
                &[Value::Null; 64]
            ),
            Err(Fault::Capacity)
        ));
        assert!(matches!(heap.kind(next), Err(Fault::InvalidState)));
        let bound = heap
            .create_bound_function(&Local, &mut budget, target, None, Value::Undefined, &[])
            .unwrap();
        assert_eq!(bound, next);
        assert_eq!(heap.bound_argument(bound, 0).unwrap(), Value::Undefined);
    }
}
