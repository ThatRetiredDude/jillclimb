//! Protocol tests for intercepted array indices.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access::Get;
use jillclimb_array_copy::Range;
use jillclimb_array_read::{Mode, Step};
use jillclimb_call::{Arguments, CallStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy};
use jillclimb_value::{ObjectId, Value};

fn fixture(policy: &Policy) -> (OwnedHeap<Local>, OwnedBudget, ObjectId, ObjectId) {
    let mut budget = Budget::new(policy);
    let (heap, source, proxy) = intercepted(&mut budget);
    (heap, budget, source, proxy)
}

fn intercepted(budget: &mut Budget) -> (OwnedHeap<Local>, ObjectId, ObjectId) {
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    ready(heap.reserve(&Local, budget, 10, 32)).unwrap();
    let target = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let proxy = heap
        .create_object(
            &Local,
            budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target,
                    handler: target,
                }),
            },
            None,
        )
        .unwrap();
    let source = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    (heap, source, proxy)
}

fn has<R>(heap: &Heap<Local>, step: CallStep<R>, proxy: ObjectId, index: &str) -> R
where
    R: Copy,
{
    let CallStep::Call {
        callee,
        args: Arguments::Two([target, Value::String(key)]),
        resume,
        ..
    } = step
    else {
        panic!("protected HasProperty")
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectHas).unwrap());
    assert_eq!(target, Value::Object(proxy));
    assert_eq!(
        heap.string(key).unwrap(),
        index.encode_utf16().collect::<Vec<_>>()
    );
    resume
}

/// Numeric namespace exports are live for both traversal modes.
/// Presence only skips absent names and never hides a binding error.
#[test]
fn live_exports() {
    use jillclimb_call::{BuiltinStep, ErrorKind};
    use jillclimb_heap::NamespaceTarget;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let namespace = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 5, 4)).unwrap();
        let name = heap.intern_index(&Local, &mut budget, 0).unwrap();
        let mut batch = heap.batch();
        let cell = batch.create_export(&Local, &mut budget, 1, None).unwrap();
        batch.commit();
        heap.prepend_export(
            &Local,
            &mut budget,
            namespace,
            name,
            NamespaceTarget::Cell(cell),
        )
        .unwrap();
        let child = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(namespace))
            .unwrap();
        for current in [None, Some(Value::Undefined), Some(Value::Number(7.0))] {
            if let Some(value) = current {
                heap.edit_export(cell, 1)
                    .unwrap()
                    .set(&Local, &mut budget, value)
                    .unwrap();
            }
            for receiver in [namespace, child] {
                for mode in [Mode::Dense, Mode::Sparse] {
                    let read = ready(jillclimb_array_read::begin(
                        &Local,
                        &mut budget,
                        &mut heap,
                        receiver,
                        0,
                        mode,
                    ))
                    .unwrap();
                    if let Some(value) = current {
                        assert!(matches!(read,Step::Value(v) if v==value));
                    } else {
                        assert!(matches!(
                            read,
                            Step::Invoke(CallStep::Complete(BuiltinStep::Error(
                                ErrorKind::Reference
                            )))
                        ));
                    }
                    let missing = ready(jillclimb_array_read::begin(
                        &Local,
                        &mut budget,
                        &mut heap,
                        receiver,
                        1,
                        mode,
                    ))
                    .unwrap();
                    match mode {
                        Mode::Sparse => assert!(matches!(missing, Step::Absent)),
                        Mode::Dense => assert!(matches!(missing, Step::Value(Value::Undefined))),
                    }
                }
            }
        }
    }
}

/// Sparse reads perform a protected presence check. Both sparse and
/// dense Get preserve the original receiver on intercepted prototypes.
#[test]
fn inherited_presence_and_get() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, source, proxy) = fixture(&policy);
        let index = 111_222;
        let Step::Invoke(step) = ready(jillclimb_array_read::begin(
            &Local,
            &mut budget,
            &mut heap,
            source,
            index,
            Mode::Sparse,
        ))
        .unwrap() else {
            panic!("missing presence check")
        };
        let next = has(&heap, step, proxy, "111222");
        assert!(matches!(
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Null)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(false))).unwrap(),
            Step::Absent
        ));
        let sparse =
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(true))).unwrap();
        let dense = ready(jillclimb_array_read::begin(
            &Local,
            &mut budget,
            &mut heap,
            source,
            index,
            Mode::Dense,
        ))
        .unwrap();
        for step in [sparse, dense] {
            let Step::Invoke(CallStep::Call {
                callee,
                args: Arguments::Three([target, Value::String(key), receiver]),
                resume,
                ..
            }) = step
            else {
                panic!("protected Get")
            };
            assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
            assert_eq!(target, Value::Object(proxy));
            assert_eq!(receiver, Value::Object(source));
            assert_eq!(heap.string(key).unwrap(), b"111222".map(u16::from));
            let done = ready(resume.resume(&Local, &mut budget, &mut heap, Value::Null)).unwrap();
            assert!(matches!(done, Step::Value(Value::Null)));
        }
    }
}

/// A presence trap can change the chain. Get starts again at the source,
/// and a newly absent property still yields an own undefined value.
#[test]
fn changed_chain_after_has() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, source, proxy) = fixture(&policy);
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let range = Range {
            source,
            target,
            from: 1,
            to: 0,
            count: 2,
            mode: jillclimb_array_copy::Mode::Sparse,
        };
        let step = ready(range.begin(&Local, &mut budget, &mut heap))
            .unwrap()
            .unwrap();
        let next = has(&heap, step, proxy, "1");
        assert!(
            ready(jillclimb_array_write::define(
                &Local,
                &mut budget,
                &mut heap,
                source,
                1,
                Value::Number(7.0)
            ))
            .unwrap()
        );
        let step = ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(true)))
            .unwrap()
            .unwrap();
        let next = has(&heap, step, proxy, "2");
        assert!(
            heap.set_prototype(&Local, &mut budget, source, None)
                .unwrap()
        );
        assert!(
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(true)))
                .unwrap()
                .is_none()
        );
        for (index, expected) in [Value::Number(7.0), Value::Undefined]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                jillclimb_access::indexed(&Local, &mut budget, &heap, target, index).unwrap(),
                Some(Get::Value(expected))
            );
        }
    }
}

/// A proxy move resumes once per accepted write. Failure to delete the
/// next absent element is a strict rejection and stops the traversal.
#[test]
fn interrupted_move() {
    use jillclimb_call::{BuiltinStep, ErrorKind};
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, source, proxy) = fixture(&policy);
        assert!(
            heap.set_prototype(&Local, &mut budget, source, None)
                .unwrap()
        );
        assert!(
            ready(jillclimb_array_write::define(
                &Local,
                &mut budget,
                &mut heap,
                source,
                2,
                Value::Null
            ))
            .unwrap()
        );
        let range = Range {
            source,
            target: proxy,
            from: 0,
            to: 1,
            count: 3,
            mode: jillclimb_array_copy::Mode::MoveBackward,
        };
        let Some(CallStep::Call {
            callee,
            args,
            resume,
            ..
        }) = ready(range.begin(&Local, &mut budget, &mut heap)).unwrap()
        else {
            panic!("protected set")
        };
        assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectSet).unwrap());
        assert_eq!(
            args.as_ref(),
            [
                Value::Object(proxy),
                Value::Number(3.0),
                Value::Null,
                Value::Object(proxy)
            ]
        );
        let next =
            ready(resume.resume(&Local, &mut budget, &mut heap, Value::Boolean(true))).unwrap();
        let Some(CallStep::Call {
            callee,
            args,
            resume,
            ..
        }) = next
        else {
            panic!("protected delete")
        };
        assert_eq!(
            callee,
            heap.intrinsic(Intrinsic::ReflectDeleteProperty).unwrap()
        );
        assert_eq!(args.as_ref(), [Value::Object(proxy), Value::Number(2.0)]);
        let rejected =
            ready(resume.resume(&Local, &mut budget, &mut heap, Value::Boolean(false))).unwrap();
        assert!(matches!(
            rejected,
            Some(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
        ));
    }
}

/// A pending sparse read must never read the corresponding key
/// in another heap, even when both the receiver slot and payer match.
#[test]
fn sparse_reply_keeps_the_original_heap() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, source, proxy) = fixture(&policy);
        let (mut peer, same, _) = intercepted(&mut budget);
        let mut other = Budget::new(&policy);
        assert_eq!(source, same);
        let Step::Invoke(step) = ready(jillclimb_array_read::begin(
            &Local,
            &mut budget,
            &mut heap,
            source,
            1,
            Mode::Sparse,
        ))
        .unwrap() else {
            panic!("presence check");
        };
        let next = has(&heap, step, proxy, "1");
        for (target, value) in [(&mut peer, 13.0), (&mut heap, 21.0)] {
            assert!(
                ready(jillclimb_array_write::define(
                    &Local,
                    &mut budget,
                    target,
                    source,
                    1,
                    Value::Number(value)
                ))
                .unwrap()
            );
        }
        for present in [true, false] {
            let before = budget.used(jillclimb_policy::Resource::Fuel);
            let reply = ready(next.resume(&Local, &mut budget, &mut peer, Value::Boolean(present)));
            assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
            let reply = ready(next.resume(&Local, &mut other, &mut heap, Value::Boolean(present)));
            assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
            assert_eq!(budget.used(jillclimb_policy::Resource::Fuel), before);
            assert_eq!(other.used(jillclimb_policy::Resource::Fuel), 0);
        }
        let Step::Invoke(CallStep::Call { resume: get, .. }) = ready(jillclimb_array_read::begin(
            &Local,
            &mut budget,
            &mut heap,
            source,
            2,
            Mode::Dense,
        ))
        .unwrap() else {
            panic!("missing Get")
        };
        assert!(matches!(
            ready(get.resume(&Local, &mut budget, &mut peer, Value::Object(same))),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(get.resume(&Local, &mut budget, &mut heap, Value::Object(source))).unwrap(),
            Step::Value(Value::Object(id)) if id == source
        ));
        assert!(matches!(
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(true))).unwrap(),
            Step::Value(Value::Number(21.0))
        ));
    }
}

/// A range that performs Has on a private receiver must publish the
/// receiver before the trap. Its saved move belongs to that heap.
#[test]
fn publish_before_presence() {
    use jillclimb_array_copy::{Destination, Mode as Direction};
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, _, proxy) = fixture(&policy);
        let (mut peer, _, peer_proxy) = intercepted(&mut budget);
        let same = peer
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(peer_proxy))
            .unwrap();
        let mut batch = heap.batch();
        let source = batch
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
            .unwrap();
        assert_eq!(source, same);
        let range = Range {
            source,
            target: source,
            from: 0,
            to: 1,
            count: 1,
            mode: Direction::MoveForward,
        };
        let step =
            ready(range.begin_in(&Local, &mut budget, &mut Destination::Private(&mut batch)))
                .unwrap()
                .unwrap();
        drop(batch);
        let next = has(&heap, step, proxy, "0");
        let before = budget.used(jillclimb_policy::Resource::Fuel);
        assert!(matches!(next.range(&peer), Err(Fault::InvalidState)));
        assert!(matches!(
            ready(next.resume(&Local, &mut budget, &mut peer, Value::Boolean(false))),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(jillclimb_policy::Resource::Fuel), before);
        assert_eq!(next.range(&heap).unwrap().source, source);
        assert!(
            ready(next.resume(&Local, &mut budget, &mut heap, Value::Boolean(false)))
                .unwrap()
                .is_none()
        );
    }
}
