#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::pin::pin;
use std::task::{Context, Waker};

use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, KeyBuilder, Keys, ObjectKind, snapshot_keys};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_key_scope::{BuildingKeys, KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, Value};

/// The initial phase runs before acquiring any keys.
#[derive(Clone, Copy)]
struct Initial;

impl KeyOwner for Initial {
    fn retained(&self) -> Retained {
        Retained::new(None)
    }
}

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
            Ok(CallStep::<Keys>::Complete(BuiltinStep::Throw(Value::Null))),
            Err(Fault::Unsupported),
        ] {
            let keys = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
            // A batch cannot release scratch belonging to the outer heap.
            {
                let mut batch = heap.batch();
                let scope = KeyScope::new(keys, &mut budget, &mut batch);
                assert!(matches!(scope, Err(Fault::InvalidState)));
            }
            budget.check(&Local).unwrap();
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
        // Neither the initial phase nor the caller owns an inner list.
        // Reject both continuations and unwind just the rejected frame.
        let inner = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
        let guard = KeyScope::start(inner, &mut budget, &mut heap).unwrap();
        let step = CallStep::Call {
            callee: id,
            receiver: Value::Undefined,
            args: Arguments::None,
            resume: Initial,
        };
        assert!(matches!(guard.finish(Ok(step)), Err(Fault::InvalidState)));
        keys.check(&heap).unwrap();
        let inner = ready(snapshot_keys(&Local, &mut budget, &mut heap, id, &[])).unwrap();
        let guard = KeyScope::new(inner, &mut budget, &mut heap).unwrap();
        assert!(matches!(
            guard.finish(Ok(step.map_resume(|_| keys))),
            Err(Fault::InvalidState)
        ));
        keys.check(&heap).unwrap();
        // An inner handler that has yet to collect its keys must not
        // release the caller's live list on an early return or error.
        let empty = KeyScope::new(Initial, &mut budget, &mut heap).unwrap();
        assert!(matches!(
            empty.finish(Err(Fault::Unsupported)),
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

/// Equal heap-local counts must not let a foreign frame retire or
/// take over an inner list, even outside a checked guest handoff.
#[test]
fn colliding_serials() {
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let id = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let outer = KeyBuilder::begin(&Local, &mut budget, &mut heap)
        .unwrap()
        .keys();
    let inner = KeyBuilder::begin(&Local, &mut budget, &mut heap)
        .unwrap()
        .keys();
    let mut other = Heap::new();
    let mut credit = Budget::new(&Policy::permissive());
    KeyBuilder::begin(&Local, &mut credit, &mut other)
        .unwrap()
        .keys()
        .release(&mut credit, &mut other)
        .unwrap();
    let foreign = KeyBuilder::begin(&Local, &mut credit, &mut other)
        .unwrap()
        .keys();
    assert_eq!(
        foreign.release(&mut budget, &mut heap),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        KeyScope::new(foreign, &mut budget, &mut heap),
        Err(Fault::InvalidState)
    ));
    let step = CallStep::Call {
        callee: id,
        receiver: Value::Undefined,
        args: Arguments::None,
        resume: foreign,
    };
    let guard = KeyScope::new(inner, &mut budget, &mut heap).unwrap();
    assert!(matches!(guard.finish(Ok(step)), Err(Fault::InvalidState)));
    outer.release(&mut budget, &mut heap).unwrap();
    foreign.release(&mut credit, &mut other).unwrap();
    assert!(!heap.has_work());
    assert!(!other.has_work());
}

/// Even a stop just after the last push must prevent publication.
#[test]
fn stopped_list_releases_its_keys() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
        let memory = budget.used(Resource::MemoryBytes);
        let mut list = BuildingKeys::begin(&Local, &mut budget, &mut heap).unwrap();
        ready(list.push(key)).unwrap();
        list.read().0.invalidate();
        assert!(matches!(list.transfer(), Err(Fault::InvalidState)));
        assert!(!heap.has_work());
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Independent issuers start at the same number. Neither a host with
/// identical storage types nor a move of the owner may confuse their lists.
#[test]
fn independent_issuers() {
    use jillclimb_heap::{HeapHost, KeyFrames};
    use jillclimb_policy::Host;

    struct Provider<const SECOND: bool>;

    impl<const SECOND: bool> Host for Provider<SECOND> {
        type Error = <Local as Host>::Error;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl<const SECOND: bool> HeapHost for Provider<SECOND> {
        const KEY_FRAMES: &'static KeyFrames = {
            static FIRST: KeyFrames = KeyFrames::new();
            static OTHER: KeyFrames = KeyFrames::new();
            if SECOND { &OTHER } else { &FIRST }
        };

        type HeapSlots = <Local as HeapHost>::HeapSlots;
        type StringUnits = <Local as HeapHost>::StringUnits;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
            Local.heap_slots(count).await
        }

        async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
            Local.string_units(count).await
        }
    }

    let mut budget = Budget::new(&Policy::permissive());
    let mut first = Heap::new();
    let mut other = Heap::new();
    let first_keys = KeyBuilder::begin(&Provider::<false>, &mut budget, &mut first)
        .unwrap()
        .keys();
    let other_keys = KeyBuilder::begin(&Provider::<true>, &mut budget, &mut other)
        .unwrap()
        .keys();
    let mut moved = first;
    assert_eq!(other_keys.check(&moved), Err(Fault::InvalidState));
    assert_eq!(first_keys.check(&other), Err(Fault::InvalidState));
    first_keys.release(&mut budget, &mut moved).unwrap();
    other_keys.release(&mut budget, &mut other).unwrap();
}

/// The paying account follows a key list through nested frames, setup and
/// owner moves. A wrong account must lose neither credits nor its usability.
#[test]
fn charged_list_keeps_its_payer() {
    let mut budget = Budget::new(&Policy::default());
    let mut other = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
    let before = budget.used(Resource::MemoryBytes);
    other.charge(&Local, Resource::MemoryBytes, before).unwrap();

    let mut second = Heap::new();
    let second_keys = KeyBuilder::begin(&Local, &mut other, &mut second)
        .unwrap()
        .keys();
    let mut builder = KeyBuilder::begin(&Local, &mut budget, &mut heap).unwrap();
    ready(builder.push(&Local, &mut budget, &mut heap, key)).unwrap();
    let outer = builder.keys();
    assert_eq!(
        outer.release(&mut other, &mut heap),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        ready(builder.push(&Local, &mut other, &mut heap, key)),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        KeyBuilder::begin(&Local, &mut other, &mut heap),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        KeyScope::new(outer, &mut other, &mut heap),
        Err(Fault::InvalidState)
    ));
    second_keys.release(&mut other, &mut second).unwrap();
    other.check(&Local).unwrap();
    assert_eq!(other.used(Resource::MemoryBytes), before);

    let mut moved = budget;
    let inner = KeyBuilder::begin(&Local, moved.host_setup().budget(), &mut heap).unwrap();
    inner.keys().release(&mut moved, &mut heap).unwrap();
    outer.release(&mut moved, &mut heap).unwrap();
    assert_eq!(moved.used(Resource::MemoryBytes), before);
}

/// A wrong meter cannot replace either charged buffer, even if it has a
/// sufficient balance. Correct collection still retires every unused byte.
#[test]
fn only_the_payer_can_replace_the_graph() {
    let memory = Resource::MemoryBytes;
    for funded in [false, true] {
        let mut payer = Budget::new(&Policy::default());
        let mut foreign = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut payer, 3, 1)).unwrap();
        let id = heap
            .create_object(&Local, &mut payer, ObjectKind::Ordinary, None)
            .unwrap();
        let before = payer.used(memory);
        let other = if funded { before } else { 0 };
        foreign.charge(&Local, memory, other).unwrap();
        assert_eq!(
            ready(heap.collect(&Local, &mut foreign)),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            ready(heap.reserve(&Local, &mut foreign, 4, 2)),
            Err(Fault::InvalidState)
        );
        assert!(matches!(
            ready(snapshot_keys(&Local, &mut foreign, &mut heap, id, &[])),
            Err(Fault::InvalidState)
        ));
        foreign.check(&Local).unwrap();
        assert_eq!(foreign.used(memory), other);
        assert_eq!(payer.used(memory), before);
        ready(heap.collect(&Local, &mut payer)).unwrap();
        assert_eq!(payer.used(memory), size_of::<jillclimb_heap::HeapSlot>());
        assert!(matches!(heap.kind(id).unwrap(), ObjectKind::Ordinary));
    }
}
