#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::pin::pin;
use std::task::{Context, Waker};

use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, ObjectKind, snapshot_keys};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, Value};

/// Guest requests retain the list. A throw, terminal fault, or drop
/// while awaiting host storage releases the original charge.
#[test]
fn lifetime() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
        assert!(
            heap.define(
                &Local,
                &mut budget,
                id,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        let memory = budget.used(Resource::MemoryBytes);
        for outcome in [
            Ok(CallStep::<()>::Complete(BuiltinStep::Throw(Value::Null))),
            Err(Fault::Unsupported),
        ] {
            let keys = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
            let step = CallStep::Call {
                callee: id,
                receiver: Value::Undefined,
                args: Arguments::None,
                resume: keys,
            };
            let scope = KeyScope::new(keys, &mut budget, &mut heap).unwrap();
            let CallStep::Call { resume, .. } = scope.finish(Ok(step)).unwrap() else {
                panic!()
            };
            assert!(heap.has_work());
            let scope = KeyScope::new(resume, &mut budget, &mut heap).unwrap();
            let fault = outcome.is_err();
            assert_eq!(scope.finish(outcome).is_err(), fault);
            assert!(!heap.has_work());
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            assert!(matches!(
                KeyScope::new(resume, &mut budget, &mut heap),
                Err(Fault::InvalidState)
            ));
        }
        let keys = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
        // An inner handler that has yet to collect its keys must not
        // release the caller's live list on an early return or error.
        let empty = KeyScope::optional(None, &mut budget, &mut heap).unwrap();
        assert!(matches!(
            empty.finish::<()>(Err(Fault::Unsupported)),
            Err(Fault::Unsupported)
        ));
        keys.check(&heap).unwrap();
        {
            let mut future = pin!(async {
                let _scope = KeyScope::new(keys, &mut budget, &mut heap).unwrap();
                pending::<()>().await;
            });
            assert!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert!(!heap.has_work());
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Releasing behind the scope's back is an invalid internal transition.
/// Destruction latches the fault even though Drop cannot return it.
#[test]
fn unbalanced_release() {
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let id = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let keys = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
    let mut guard = KeyScope::new(keys, &mut budget, &mut heap).unwrap();
    let (b, h) = guard.parts();
    keys.release(b, h).unwrap();
    drop(guard);
    assert_eq!(budget.status::<()>(), Err(Fault::InvalidState));
}
