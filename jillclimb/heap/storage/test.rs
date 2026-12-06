#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::convert::Infallible;
use std::rc::Rc;

use heap::{Heap, HeapHost, HeapSlot, ObjectKind, snapshot_keys};
use heap_test_host::ready;
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use property::Descriptor;
use value::{PropertyKey, Value};

#[derive(Default)]
struct Provider {
    slots: Rc<Cell<isize>>,
    units: Rc<Cell<isize>>,
    requests: Cell<usize>,
}

impl Host for Provider {
    type Error = Infallible;
    fn cancelled(&self) -> bool {
        false
    }
}

impl HeapHost for Provider {
    type HeapSlots = View<HeapSlot>;
    type StringUnits = View<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Infallible> {
        self.requests.set(self.requests.get() + 1);
        Ok(View::new(count, &self.slots))
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Infallible> {
        self.requests.set(self.requests.get() + 1);
        Ok(View::new(count, &self.units))
    }
}

struct View<T> {
    data: Vec<T>,
    count: usize,
    delta: Rc<Cell<isize>>,
}

impl<T: Default + Clone> View<T> {
    fn new(count: usize, delta: &Rc<Cell<isize>>) -> Self {
        Self {
            data: vec![T::default(); count + 1],
            count,
            delta: Rc::clone(delta),
        }
    }
}

impl<T> AsRef<[T]> for View<T> {
    fn as_ref(&self) -> &[T] {
        &self.data[..self.count.checked_add_signed(self.delta.get()).unwrap()]
    }
}

impl<T> AsMut<[T]> for View<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.data[..self.count.checked_add_signed(self.delta.get()).unwrap()]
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
            host.slots.set(delta);
            assert_eq!(heap.kind(object), Err(Fault::Capacity));
            assert_eq!(
                heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None),
                Err(Fault::Capacity)
            );
            host.slots.set(0);
            host.units.set(delta);
            assert_eq!(heap.string(name), Err(Fault::Capacity));
            assert_eq!(
                heap.intern(&host, &mut budget, &[10, 11]),
                Err(Fault::Capacity)
            );
            host.units.set(0);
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
        host.slots.set(1);
        assert_eq!(keys.next(&host, &mut budget, &heap), Err(Fault::Capacity));
        keys.release(&mut budget, &mut heap).unwrap();
        host.slots.set(0);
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
        assert_eq!(host.requests.get(), 0);
        assert_eq!(heap.slot_count(), Ok(0));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}
