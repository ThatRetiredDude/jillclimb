//! Publication of newly settled intrinsic promises.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::ready;
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_jobs::Settlement;
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_promise_objects::completed;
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

fn full_heap(host: &Store, budget: &mut Budget) -> Heap<Store> {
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

/// Reject an invalid handle before growing the heap. A successful
/// publication uses the intrinsic prototype and preserves the reason.
#[test]
fn settlement() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = full_heap(&host, &mut budget);
    let proto = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let before = heap.slot_count().unwrap();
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
            assert_eq!(budget.used(Resource::HostOperations), 0);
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
