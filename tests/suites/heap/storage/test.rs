#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, snapshot_keys};
use jillclimb_heap_test_host::ready;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

#[derive(Default)]
struct Provider {
    slots: Arc<AtomicIsize>,
    units: Arc<AtomicIsize>,
    requests: AtomicUsize,
    checks_left: Mutex<Option<usize>>,
}

impl Host for Provider {
    type Error = Infallible;
    fn cancelled(&self) -> bool {
        let mut remaining = self.checks_left.lock().unwrap();
        match *remaining {
            None => false,
            Some(0) => true,
            Some(n) => {
                *remaining = Some(n - 1);
                false
            }
        }
    }
}

impl HeapHost for Provider {
    type HeapSlots = View<HeapSlot>;
    type StringUnits = View<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Infallible> {
        self.requests.fetch_add(1, Relaxed);
        Ok(View::new(count, &self.slots))
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Infallible> {
        self.requests.fetch_add(1, Relaxed);
        Ok(View::new(count, &self.units))
    }
}

struct View<T> {
    data: Vec<T>,
    count: usize,
    delta: Arc<AtomicIsize>,
}

impl<T: Default + Clone> View<T> {
    fn new(count: usize, delta: &Arc<AtomicIsize>) -> Self {
        Self {
            data: vec![T::default(); count + 1],
            count,
            delta: Arc::clone(delta),
        }
    }
}

impl<T> AsRef<[T]> for View<T> {
    fn as_ref(&self) -> &[T] {
        &self.data[..self
            .count
            .checked_add_signed(self.delta.load(Relaxed))
            .unwrap()]
    }
}

impl<T> AsMut<[T]> for View<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.data[..self
            .count
            .checked_add_signed(self.delta.load(Relaxed))
            .unwrap()]
    }
}

/// A view changing length after admission can never extend a guest arena
/// or change the charged amount. Restoring the view permits retry.
#[test]
fn retained_capacity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 4, 4)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let name = heap.intern(&host, &mut budget, &[0xd800, 0xdc00]).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        for delta in [-1, 1] {
            host.slots.store(delta, Relaxed);
            assert_eq!(heap.kind(object), Err(Fault::Capacity));
            assert_eq!(
                heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None),
                Err(Fault::Capacity)
            );
            host.slots.store(0, Relaxed);
            host.units.store(delta, Relaxed);
            assert_eq!(heap.string(name), Err(Fault::Capacity));
            assert_eq!(
                heap.intern(&host, &mut budget, &[10, 11]),
                Err(Fault::Capacity)
            );
            host.units.store(0, Relaxed);
            assert_eq!(heap.slot_count(), Ok(2));
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(heap.string(name).unwrap(), [0xd800, 0xdc00]);
            assert_eq!(heap.kind(object), Ok(ObjectKind::Ordinary));
        }
        let key = PropertyKey::String(name);
        assert!(
            heap.define(
                &host,
                &mut budget,
                object,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        let mut keys = ready(snapshot_keys(&host, &mut budget, &mut heap, object, &[])).unwrap();
        host.slots.store(1, Relaxed);
        assert_eq!(keys.next(&host, &mut budget, &heap), Err(Fault::Capacity));
        keys.release(&mut budget, &mut heap).unwrap();
        host.slots.store(0, Relaxed);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert!(!heap.has_work());
        ready(heap.reserve(&host, &mut budget, 3, 3)).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 2 * bytes);
    }
}

/// A doomed aggregate reservation is refused before either host request,
/// even when each part would fit in isolation.
#[test]
fn combined_peak() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        policy.set(Resource::MemoryBytes, Limit::Finite(size_of::<HeapSlot>()));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            ready(heap.reserve(&host, &mut budget, 1, 1)),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        );
        assert_eq!(host.requests.load(Relaxed), 0);
        assert_eq!(heap.slot_count(), Ok(0));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

/// Each visited property still consumes fuel and checks cancellation
/// even when the complete walk uses one checked immutable slot view.
#[test]
fn lookup_limits() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 17, 8)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut names = Vec::new();
        for n in 0..8 {
            let value = Value::Number(f64::from(n));
            let descriptor = Descriptor::data(value);
            let key = PropertyKey::String(heap.intern(&host, &mut budget, &[n]).unwrap());
            assert!(
                heap.define(&host, &mut budget, object, key, descriptor.into())
                    .unwrap()
            );
            names.push((key, value));
        }
        // One own lookup charge plus one for each candidate on the
        // backward path. Hash prefixes can skip unrelated properties.
        let visits = [2, 3, 3, 4, 4, 3, 5, 4];
        assert_eq!(names.len(), visits.len());
        for ((key, value), visits) in names.into_iter().rev().zip(visits) {
            let read = |budget: &mut Budget| {
                let Some(Descriptor {
                    kind: Kind::Data { value, .. },
                    ..
                }) = heap.own(&host, budget, object, key)?
                else {
                    return Err(Fault::InvalidState);
                };
                Ok(value)
            };
            let mut exact = policy.clone();
            exact.set(Resource::Fuel, Limit::Finite(visits));
            let mut bucket = Budget::new(&exact);
            assert_eq!(read(&mut bucket), Ok(value));
            assert_eq!(bucket.used(Resource::Fuel), visits);
            exact.set(Resource::Fuel, Limit::Finite(visits - 1));
            assert_eq!(
                read(&mut Budget::new(&exact)),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            *host.checks_left.lock().unwrap() = Some(visits - 1);
            assert_eq!(read(&mut Budget::new(&policy)), Err(Fault::Cancelled));
            *host.checks_left.lock().unwrap() = None;
            assert_eq!(read(&mut budget), Ok(value));
        }
    }
}

/// Every cancelled search or link construction leaves the previously
/// published head unchanged. A retry can reuse the same reserved slot.
#[test]
fn interrupted_property_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 66, 0)).unwrap();
        let owner = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut keys = Vec::new();
        let data = Descriptor::data(Value::Null);
        for unit in 0..64 {
            let key = PropertyKey::String(heap.intern(&host, &mut budget, &[unit]).unwrap());
            assert!(
                heap.define(&host, &mut budget, owner, key, data.into())
                    .unwrap()
            );
            keys.push(key);
        }
        let key = PropertyKey::String(heap.intern(&host, &mut budget, &[65535]).unwrap());
        let count = heap.slot_count().unwrap();
        let mut committed = false;
        for checks in 0..150 {
            *host.checks_left.lock().unwrap() = Some(checks);
            let result = heap.define(&host, &mut Budget::new(&policy), owner, key, data.into());
            *host.checks_left.lock().unwrap() = None;
            if result == Ok(true) {
                committed = true;
                break;
            }
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(heap.slot_count().unwrap(), count);
            assert!(heap.own(&host, &mut budget, owner, key).unwrap().is_none());
        }
        assert!(committed);
        for key in keys.into_iter().chain([key]) {
            assert!(heap.own(&host, &mut budget, owner, key).unwrap().is_some());
        }
        assert_eq!(host.requests.load(Relaxed), 1);
    }
}

/// Compare interleaved owners and permuted, previously interned keys to
/// independent tables through deletion and recreation, even across slot gaps.
#[test]
fn permuted_keys() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let gap = usize::from(u16::MAX);
    ready(heap.reserve(&host, &mut budget, 8000 + gap, 2048)).unwrap();
    let mut keys = Vec::new();
    for unit in 0..1024 {
        let name = heap.intern(&host, &mut budget, &[unit, 0xd800]).unwrap();
        let symbol = heap.create_symbol(&host, &mut budget, Some(name)).unwrap();
        keys.extend([PropertyKey::String(name), PropertyKey::Symbol(symbol)]);
    }
    let first = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let second = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut tables = [
        (first, vec![None; keys.len()]),
        (second, vec![None; keys.len()]),
    ];
    for round in 0..3 {
        for i in 0..keys.len() {
            let index = (i * 787 + round) % keys.len();
            let key = keys[index];
            // Interleave the owners, except for a run exceeding the width
            // of every short link in the first object's history.
            if round == 0 && i == 500 {
                for _ in 0..gap {
                    heap.create_symbol(&host, &mut budget, None).unwrap();
                }
            }
            let choice = usize::from((500..900).contains(&i) || i.is_multiple_of(3));
            let (owner, expected) = &mut tables[choice];
            if round == 1 {
                assert!(heap.delete(&host, &mut budget, *owner, key).unwrap());
                expected[index] = None;
            } else {
                let value =
                    Value::Number(f64::from(u32::try_from(i + round * keys.len()).unwrap()));
                assert!(
                    heap.define(
                        &host,
                        &mut budget,
                        *owner,
                        key,
                        Descriptor::data(value).into()
                    )
                    .unwrap()
                );
                expected[index] = Some(value);
            }
        }
        for (owner, expected) in &tables {
            for (&key, &value) in keys.iter().zip(expected) {
                let actual = heap.own(&host, &mut budget, *owner, key).unwrap().map(|d| {
                    let Kind::Data { value, .. } = d.kind else {
                        panic!()
                    };
                    value
                });
                assert_eq!(actual, value);
            }
        }
    }
}
