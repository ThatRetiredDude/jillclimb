//! Publication of intrinsic promises, captured executors and native reactions.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_jobs::{Capture, Function, Job, Jobs, Reactions, Settlement};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_promise_objects::{Capability, Functions, attach, capture, completed};
use jillclimb_value::{ObjectId, Value};

#[derive(Default)]
struct Store {
    mode: Mutex<Mode>,
    cancelled: AtomicBool,
}

impl Host for Store {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Store {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> io::Result<Self::HeapSlots> {
        let mode = *self.mode.lock().unwrap();
        let count = match mode {
            Mode::Exact => count,
            Mode::Short => count - 1,
            Mode::Long => count + 1,
            Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Mode::Suspend | Mode::Cancel => pending().await,
        };
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, _: usize) -> io::Result<Self::StringUnits> {
        panic!("unneeded string storage")
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Exact,
    Short,
    Long,
    Refuse,
    Suspend,
    Cancel,
}

fn full_heap<H>(host: &H, budget: &mut Budget) -> Heap<H>
where
    H: HeapHost,
{
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1;
    ready(heap.reserve(host, budget, slots, 0)).unwrap();
    heap.initialize_roots(host, budget).unwrap();
    let proto = heap
        .create_object(host, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::PromisePrototype, proto)
        .unwrap();
    heap
}

fn callback_heap(budget: &mut Budget) -> Heap<Local> {
    let mut heap = full_heap(&Local, budget);
    ready(heap.reserve(&Local, budget, 16, 10)).unwrap();
    let prototype = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::FunctionPrototype, prototype)
        .unwrap();
    heap
}

/// Reject an invalid handle before growing the heap. A successful
/// publication uses the intrinsic prototype and preserves the reason.
/// A module cannot attach resolving functions to that prototype or reopen
/// a settled promise.
#[test]
fn settlement() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = full_heap(&host, &mut budget);
    let proto = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let before = heap.slot_count().unwrap();
    assert!(matches!(
        ready(Capability::module(&host, &mut budget, &mut heap, proto)),
        Err(Fault::InvalidState)
    ));
    let invalid = Value::Object(ObjectId::new(before));
    assert!(matches!(
        ready(completed(&host, &mut budget, &mut heap, Err(invalid))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), before);
    let reason = Value::Object(proto);
    for (result, expected) in [
        (Ok(()), Settlement::Fulfilled(Value::Undefined)),
        (Err(reason), Settlement::Rejected(reason)),
    ] {
        let id = ready(completed(&host, &mut budget, &mut heap, result)).unwrap();
        assert!(matches!(
            ready(Capability::module(&host, &mut budget, &mut heap, id)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.prototype(id).unwrap(), Some(proto));
        let ObjectKind::Promise(promise) = heap.kind(id).unwrap() else {
            panic!("missing intrinsic promise");
        };
        assert_eq!(promise.result(), Some(expected));
    }
    assert_eq!(heap.slot_count().unwrap(), before + 2);
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// Failed or cancelled host growth publishes no object or reservation.
/// Cancellation remains terminal. Other attempts can retry on the same heap.
#[test]
fn growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        for mode in [
            Mode::Short,
            Mode::Long,
            Mode::Refuse,
            Mode::Suspend,
            Mode::Cancel,
        ] {
            let host = Store::default();
            let mut budget = Budget::new(&policy);
            let mut heap = full_heap(&host, &mut budget);
            let before = heap.slot_count().unwrap();
            let memory = budget.used(Resource::MemoryBytes);
            *host.mode.lock().unwrap() = mode;
            {
                let mut task = pin!(completed(&host, &mut budget, &mut heap, Ok(())));
                let mut cx = Context::from_waker(Waker::noop());
                let result = task.as_mut().poll(&mut cx);
                match mode {
                    Mode::Short | Mode::Long => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))));
                    }
                    Mode::Refuse => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Host(error)))
                            if error.kind() == io::ErrorKind::OutOfMemory));
                    }
                    Mode::Suspend => assert!(result.is_pending()),
                    Mode::Cancel => {
                        assert!(result.is_pending());
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                        host.cancelled.store(false, Relaxed);
                    }
                    Mode::Exact => unreachable!(),
                }
            }
            assert_eq!(heap.slot_count().unwrap(), before);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            *host.mode.lock().unwrap() = Mode::Exact;
            let result = ready(completed(&host, &mut budget, &mut heap, Ok(())));
            if matches!(mode, Mode::Cancel) {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                assert_eq!(result.unwrap().index(), before);
            }
        }
    }
}

/// Reactions without a result capability require both handlers and a
/// branded source. Denying admission must roll back the staged handler.
#[test]
fn invalid_reactions_rollback_the_native_handler() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let source = ready(completed(&Local, &mut budget, &mut heap, Ok(()))).unwrap();
    let original = heap.kind(source).unwrap();
    let ordinary = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let mut jobs = Jobs::new();
    ready(jobs.reserve(&Local, &mut budget)).unwrap();
    let slots = heap.slot_count().unwrap();
    for (id, fulfill, reject) in [
        (ordinary, true, true),
        (source, false, true),
        (source, true, false),
        (source, true, true),
    ] {
        let mut batch = heap.batch();
        let mut functions = Functions::new(&Local, &mut budget, &mut batch).unwrap();
        assert!(matches!(
            functions.reaction(ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        ));
        let outcome = Settlement::Fulfilled(Value::Null);
        let handler = functions.thunk(outcome).unwrap();
        let reactions = Reactions {
            fulfilled: fulfill.then_some(handler),
            rejected: reject.then_some(handler),
            capability: None,
        };
        let result = ready(attach(&Local, &mut budget, batch, &mut jobs, id, reactions));
        if id == source && fulfill && reject {
            result.unwrap();
            assert_eq!(
                heap.kind(handler).unwrap(),
                ObjectKind::PromiseFunction(Function::Thunk(outcome))
            );
            assert_eq!(budget.used(Resource::Jobs), 1);
            let queued = jobs.peek().unwrap().unwrap();
            assert_eq!(queued.realm, heap.realm());
            assert_eq!(jobs.pop(&Local, &mut budget).unwrap(), Some(queued.job));
            assert_eq!(
                queued.job,
                Job::Reaction {
                    promise: source,
                    reactions
                }
            );
        } else {
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(heap.kind(source).unwrap(), original);
            assert_eq!(heap.slot_count().unwrap(), slots);
        }
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Only the original executor can acquire the resolving functions.
/// An unrelated object or a copy with a stale owner must leave it empty.
#[test]
fn capability_capture_checks_the_executor_owner() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut functions = Functions::new(&Local, &mut budget, &mut heap).unwrap();
    let executor = functions.executor().unwrap();
    let yes = functions.thunk(Settlement::Fulfilled(Value::Null)).unwrap();
    let no = functions.thunk(Settlement::Rejected(Value::Null)).unwrap();
    let original = heap.kind(executor).unwrap();
    let other = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let args = (Value::Object(yes), Value::Object(no));
    for kind in [ObjectKind::Ordinary, original] {
        heap.set_kind(other, kind).unwrap();
        assert!(matches!(
            capture(&Local, &mut budget, &mut heap, other, args.0, args.1),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.kind(other).unwrap(), kind);
        assert_eq!(heap.kind(executor).unwrap(), original);
    }
    heap.set_kind(other, ObjectKind::Ordinary).unwrap();
    assert!(capture(&Local, &mut budget, &mut heap, executor, args.0, args.1).unwrap());
    assert!(!capture(&Local, &mut budget, &mut heap, executor, args.1, args.0).unwrap());
    assert!(matches!(heap.kind(executor).unwrap(),
        ObjectKind::PromiseFunction(Function::Executor { id, capture: Capture::Ready(pair) })
        if id == executor && pair.resolve == yes && pair.reject == no
    ));
}
