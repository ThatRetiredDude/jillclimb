//! Protocol tests for intercepted array indices.
#![forbid(unsafe_code)]
#![cfg(test)]

use access::Get;
use array_copy::Range;
use array_read::{Mode, Step};
use call::{Arguments, CallStep};
use heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use heap_test_host::{Local, ready};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Policy};
use value::{ObjectId, Value};

fn fixture(policy: &Policy) -> (Heap<Local>, Budget, ObjectId, ObjectId) {
    let mut budget = Budget::new(policy);
    let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 10, 32)).unwrap();
    let target = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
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
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    (heap, budget, source, proxy)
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

/// Sparse reads perform a protected presence check. Both sparse and
/// dense Get preserve the original receiver on intercepted prototypes.
#[test]
fn inherited_presence_and_get() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, source, proxy) = fixture(&policy);
        let index = 111_222;
        let Step::Invoke(step) = ready(array_read::begin(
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
            ready(next.resume(&Local, &mut budget, &mut heap, source, index, Value::Null)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(next.resume(
                &Local,
                &mut budget,
                &mut heap,
                source,
                index,
                Value::Boolean(false)
            ))
            .unwrap(),
            Step::Absent
        ));
        let sparse = ready(next.resume(
            &Local,
            &mut budget,
            &mut heap,
            source,
            index,
            Value::Boolean(true),
        ))
        .unwrap();
        let dense = ready(array_read::begin(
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
            let done =
                ready(resume.resume(&Local, &mut budget, &mut heap, source, index, Value::Null))
                    .unwrap();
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
            mode: array_copy::Mode::Sparse,
        };
        let step = ready(range.begin(&Local, &mut budget, &mut heap))
            .unwrap()
            .unwrap();
        let next = has(&heap, step, proxy, "1");
        assert!(
            ready(array_write::define(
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
                access::indexed(&Local, &mut budget, &heap, target, index).unwrap(),
                Some(Get::Value(expected))
            );
        }
    }
}
