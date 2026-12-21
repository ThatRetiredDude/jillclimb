#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, PrivateElement, copy, snapshot_keys};
use jillclimb_heap_test_host::ready;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Policy, Resource, live};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::{PrivateId, PropertyKey, Value};

#[derive(Default)]
struct Provider {
    slots: Arc<AtomicIsize>,
    slot_write: Arc<AtomicIsize>,
    units: Arc<AtomicIsize>,
    retire_slots: Arc<AtomicBool>,
    retire_units: Arc<AtomicBool>,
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
        let mut view = View::new(count, &self.slots, &self.retire_slots);
        view.write_delta = Some(Arc::clone(&self.slot_write));
        Ok(view)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Infallible> {
        self.requests.fetch_add(1, Relaxed);
        Ok(View::new(count, &self.units, &self.retire_units))
    }
}

struct View<T> {
    retire: Arc<AtomicBool>,
    data: Vec<T>,
    count: usize,
    delta: Arc<AtomicIsize>,
    write_delta: Option<Arc<AtomicIsize>>,
}

impl<T: Default + Clone> View<T> {
    fn new(count: usize, delta: &Arc<AtomicIsize>, retire: &Arc<AtomicBool>) -> Self {
        Self {
            retire: Arc::clone(retire),
            data: vec![T::default(); count + 1],
            count,
            delta: Arc::clone(delta),
            write_delta: None,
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
        let mut count = self
            .count
            .checked_add_signed(self.delta.load(Relaxed))
            .unwrap();
        if let Some(delta) = &self.write_delta {
            count = count.checked_add_signed(delta.load(Relaxed)).unwrap();
        }
        &mut self.data[..count]
    }
}

impl<T> Drop for View<T> {
    fn drop(&mut self) {
        assert!(!self.retire.swap(false, Relaxed), "host retirement");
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

/// A later capacity change cannot mask a terminal fault while interning
/// a declaration. A live budget must still reject either invalid extent.
#[test]
fn literal_preserves_the_first_stop() {
    let old = EncodedUnits::from_le_bytes(&[0, 216, 0, 0]).unwrap();
    let new = EncodedUnits::from_le_bytes(&[1, 216, 0, 0]).unwrap();
    let unit = EncodedUnits::from_le_bytes(&[0, 0]).unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut live = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut live, 2, 4)).unwrap();
        let first = heap.intern_literal(&host, &mut live, old).unwrap();
        let bytes = live.used(Resource::MemoryBytes);

        let mut cancelled = Budget::new(&policy);
        *host.checks_left.lock().unwrap() = Some(0);
        assert_eq!(cancelled.check(&host), Err(Fault::Cancelled));
        *host.checks_left.lock().unwrap() = None;
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut exhausted = Budget::new(&policy);
        assert_eq!(
            exhausted.charge(&host, Resource::Fuel, 1),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        for extent in [&host.slots, &host.units] {
            for change in [-1, 1] {
                extent.store(change, Relaxed);
                for text in [old, new, unit] {
                    assert_eq!(
                        heap.intern_literal(&host, &mut cancelled, text),
                        Err(Fault::Cancelled)
                    );
                    assert_eq!(
                        heap.intern_literal(&host, &mut exhausted, text),
                        Err(Fault::Exhausted(Resource::Fuel))
                    );
                    assert_eq!(
                        heap.intern_literal(&host, &mut live, text),
                        Err(Fault::Capacity)
                    );
                }
                extent.store(0, Relaxed);
                assert_eq!(heap.slot_count(), Ok(1));
                assert_eq!(heap.string(first).unwrap(), [0xd800, 0]);
            }
        }
        assert_eq!(heap.intern_literal(&host, &mut live, old), Ok(first));
        let second = heap.intern_literal(&host, &mut live, new).unwrap();
        assert_ne!(second, first);
        assert_eq!(heap.string(second).unwrap(), [0xd801, 0]);
        assert_eq!(live.used(Resource::MemoryBytes), bytes);
    }
}

/// A writer can change the next slot view. A new string must recheck that
/// view, then poll once more before publishing its identity and unit extent.
#[test]
fn string_publication_checks_the_new_view_and_final_cancellation() {
    check_string_publication(true);
}

/// A generated suffix for an older prefix must also finish copying the
/// prefix and recheck the host before exposing either part.
#[test]
fn copied_prefix_checks_the_new_view_and_final_cancellation() {
    check_string_publication(false);
}

fn check_string_publication(shared: bool) {
    // Different prefixes with the same polynomial state and an unpaired suffix.
    let old = [41727, 16531, 0xd801];
    let new = [0, 0xd800, 0xd801];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let units = if shared { 6 } else { 8 };
        ready(heap.reserve(&host, &mut budget, 3, units)).unwrap();
        let (first, prefix) = if shared {
            let first = heap.intern(&host, &mut budget, &old).unwrap();
            (first, heap.intern(&host, &mut budget, &new[..2]).unwrap())
        } else {
            let prefix = heap.intern(&host, &mut budget, &new[..2]).unwrap();
            (heap.intern(&host, &mut budget, &old).unwrap(), prefix)
        };
        let bytes = budget.used(Resource::MemoryBytes);
        let write = |heap: &mut Heap<Provider>, meter: &mut Budget, delta, checks| {
            let change = || {
                host.slots.store(delta, Relaxed);
                *host.checks_left.lock().unwrap() = Some(checks);
            };
            let result = if shared {
                heap.write_string(&host, meter, Some(prefix), 1, |_, tail, _| {
                    assert_eq!(tail, [0]);
                    tail[0] = new[2];
                    change();
                    Ok(1)
                })
            } else {
                heap.generate_string(&host, meter, Some(prefix), 3, |_, output, budget| {
                    budget.charge(&host, Resource::Fuel, 1)?;
                    output.push(new[2])?;
                    change();
                    Ok(())
                })
            };
            host.slots.store(0, Relaxed);
            let remaining = host.checks_left.lock().unwrap().take().unwrap();
            (result, checks - remaining)
        };
        let (result, polls) = write(&mut heap, &mut budget, -1, usize::MAX);
        assert_eq!(result, Err(Fault::Capacity));
        assert!(polls > 0);
        assert_eq!(
            write(&mut heap, &mut budget, 1, usize::MAX),
            (Err(Fault::Capacity), polls)
        );
        for checks in 0..=polls {
            let mut attempt = Budget::new(&policy);
            let mut heap = ready(heap.duplicate(&host, attempt.host_setup().budget())).unwrap();
            assert_eq!(
                write(&mut heap, &mut attempt, 0, checks),
                (Err(Fault::Cancelled), checks)
            );
            assert_eq!(attempt.check(&host), Err(Fault::Cancelled));
            assert_eq!(heap.slot_count(), Ok(2));
            assert_eq!(heap.strings().unwrap().can_extend(prefix), shared);
            assert_eq!(heap.find(&host, &mut budget, &new), Ok(None));
        }
        let (result, committed) = write(&mut heap, &mut budget, 0, polls + 1);
        let second = result.unwrap();
        assert_eq!(committed, polls + 1);
        assert_ne!(first, second);
        assert_eq!(heap.find(&host, &mut budget, &old), Ok(Some(first)));
        assert_eq!(heap.find(&host, &mut budget, &new), Ok(Some(second)));
        assert_eq!(heap.string(prefix).unwrap(), &new[..2]);
        assert_eq!(heap.slot_count(), Ok(3));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        // Only the initial pair of buffers and one pair per copy.
        assert_eq!(host.requests.load(Relaxed), 2 + 2 * (polls + 1));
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
    }
}

/// Slot growth uses spare capacity within the peak without undercharging
/// copies or changing a simultaneous request for string storage.
#[test]
fn slot_growth_near_memory_limit() {
    let size = size_of::<HeapSlot>();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for (peak, additional, units, capacity) in [
            (24 * size, 1, 0, 16),
            (24 * size - 1, 1, 0, 11),
            (20 * size, 1, 0, 10),
            (20 * size, 4, 0, 12),
            (24 * size, 1, 1, 9),
            (17 * size, 1, 0, 9),
            (17 * size - 1, 1, 0, 0),
        ] {
            policy.set(Resource::MemoryBytes, Limit::Finite(peak));
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 8, 0)).unwrap();
            let mut parent = None;
            for _ in 0..8 {
                parent = Some(
                    heap.create_object(&host, &mut budget, ObjectKind::Ordinary, parent)
                        .unwrap(),
                );
            }
            let fuel = budget.used(Resource::Fuel);
            let result = ready(heap.reserve(&host, &mut budget, additional, units));
            assert_eq!(heap.slot_count(), Ok(8));

            if capacity == 0 {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
                assert_eq!(host.requests.load(Relaxed), 1);
                assert_eq!(budget.used(Resource::Fuel), fuel);
                assert_eq!(budget.used(Resource::MemoryBytes), 8 * size);
            } else {
                result.unwrap();
                ready(heap.reserve(&host, &mut budget, capacity - 8, units)).unwrap();
                assert_eq!(host.requests.load(Relaxed), 2 + units);
                assert_eq!(budget.used(Resource::Fuel), fuel + 8);
                assert_eq!(
                    budget.used(Resource::MemoryBytes),
                    capacity * size + units * size_of::<u16>()
                );
            }
            for _ in 0..8 {
                parent = heap.prototype(parent.unwrap()).unwrap();
            }
            assert!(parent.is_none());
        }
    }
}

/// Slot preallocation near the joint peak must still admit a subsequent
/// string reservation using the memory left after copying the slots.
#[test]
fn slot_growth_leaves_room_for_string_storage() {
    const WIDTH: usize = size_of::<HeapSlot>();
    let text = [0xd800; 5 * WIDTH];
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(20 * WIDTH));
        for extra in [0, 1] {
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 8, 0)).unwrap();
            for _ in 0..8 {
                heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap();
            }
            let fuel = budget.used(Resource::Fuel);
            ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            let result = ready(heap.reserve(&host, &mut budget, 1, text.len() + extra));

            assert_eq!(budget.used(Resource::Fuel), fuel + 8);
            assert_eq!(heap.slot_count(), Ok(8));
            if extra == 0 {
                result.unwrap();
                assert_eq!(host.requests.load(Relaxed), 3);
                assert_eq!(budget.used(Resource::MemoryBytes), 20 * WIDTH);
                let id = heap.intern(&host, &mut budget, &text).unwrap();
                assert_eq!(heap.string(id).unwrap(), text);
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
                assert_eq!(host.requests.load(Relaxed), 2);
                assert_eq!(budget.used(Resource::MemoryBytes), 10 * WIDTH);
            }
        }
    }
}

/// Each doubled buffer would fit alone. The combined peak must select
/// two exact extents or fail before either request, under both presets.
#[test]
fn growth_chooses_extents_against_the_joint_peak() {
    const WIDTH: usize = size_of::<HeapSlot>();
    let first = [0xd800; WIDTH];
    let second = [0xdc00; WIDTH];
    for mut policy in [Policy::default(), Policy::permissive()] {
        // Two full slots and 2 * WIDTH UTF-16 units cost 6 * WIDTH bytes.
        // The next pair needs 9 * WIDTH bytes, or 12 * WIDTH if doubled.
        for (limit, expected) in [
            (15 * WIDTH - 1, None),
            (15 * WIDTH, Some(9 * WIDTH)),
            (18 * WIDTH - 1, Some(9 * WIDTH)),
            (18 * WIDTH, Some(12 * WIDTH)),
        ] {
            policy.set(Resource::MemoryBytes, Limit::Finite(limit));
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 2, 2 * WIDTH)).unwrap();
            let a = heap.intern(&host, &mut budget, &first).unwrap();
            let b = heap.intern(&host, &mut budget, &second).unwrap();
            assert_eq!(budget.used(Resource::MemoryBytes), 6 * WIDTH);
            let fuel = budget.used(Resource::Fuel);
            let result = ready(heap.reserve(&host, &mut budget, 1, WIDTH));
            if let Some(bytes) = expected {
                assert_eq!(result, Ok(()));
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                assert_eq!(budget.used(Resource::Fuel), fuel + 2 + 2 * WIDTH);
                assert_eq!(heap.intern(&host, &mut budget, &first), Ok(a));
                assert_eq!(host.requests.load(Relaxed), 4);
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
                assert_eq!(budget.used(Resource::MemoryBytes), 6 * WIDTH);
                assert_eq!(budget.used(Resource::Fuel), fuel);
                assert_eq!(host.requests.load(Relaxed), 2);
            }

            assert_eq!(heap.slot_count(), Ok(2));
            assert_eq!(heap.string(a).unwrap(), first);
            assert_eq!(heap.string(b).unwrap(), second);
        }
    }
}

/// Spare capacity needs no service even inside a batch. The second
/// cancellation poll still runs when the plan would change nothing.
#[test]
fn a_satisfied_growth_request_still_checks_for_cancellation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 1, 2)).unwrap();
        let mut batch = heap.batch();
        ready(batch.reserve(&host, &mut budget, 1, 2)).unwrap();
        assert_eq!(
            ready(batch.reserve(&host, &mut budget, 2, 2)),
            Err(Fault::InvalidState)
        );
        *host.checks_left.lock().unwrap() = Some(1);
        assert_eq!(
            ready(batch.reserve(&host, &mut budget, 1, 2)),
            Err(Fault::Cancelled)
        );
        *host.checks_left.lock().unwrap() = None;
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(host.requests.load(Relaxed), 2);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            size_of::<HeapSlot>() + 4
        );

        assert_eq!(batch.slot_count(), Ok(0));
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

/// A new grant never authorizes a changed extent in the old buffer.
/// Reject either source without losing the old root or refunding copied work.
#[test]
fn replacement_rechecks_both_published_extents() {
    let key = [0xd801; 257];
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 1, key.len())).unwrap();
        let id = heap.intern(&host, &mut budget, &key).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);

        // Give future requests independent views. Only a retained source
        // is invalid when read after admission of a fresh buffer.
        let slots = std::mem::take(&mut host.slots);
        let units = std::mem::take(&mut host.units);
        for (source, requests, work) in [(&slots, 1, 0), (&units, 2, 1)] {
            for delta in [-1, 1] {
                let before = host.requests.load(Relaxed);
                let fuel = budget.used(Resource::Fuel);
                source.store(delta, Relaxed);
                let result = ready(heap.reserve(&host, &mut budget, 1, 1));
                source.store(0, Relaxed);
                assert_eq!(result, Err(Fault::Capacity));
                assert_eq!(host.requests.load(Relaxed), before + requests);
                assert_eq!(budget.used(Resource::Fuel), fuel + work);
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);

                assert_eq!(heap.slot_count(), Ok(1));
                assert_eq!(heap.string(id).unwrap(), key);
                assert_eq!(Arc::strong_count(&host.slots), 1);
                assert_eq!(Arc::strong_count(&host.units), 1);
            }
        }
        let fuel = budget.used(Resource::Fuel);
        ready(heap.reserve(&host, &mut budget, 1, 1)).unwrap();
        assert_eq!(budget.used(Resource::Fuel), fuel + 1 + key.len());
        assert_eq!(budget.used(Resource::MemoryBytes), 2 * bytes);
        assert_eq!(heap.find(&host, &mut budget, &key), Ok(Some(id)));
        assert_eq!(Arc::strong_count(&slots), 1);
        assert_eq!(Arc::strong_count(&units), 1);
    }
}

/// Every cancelled search or link construction leaves the previously
/// published head unchanged. Replay with fresh credit uses the reserved slot.
#[test]
fn interrupted_property_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut committed = false;
        for checks in 0..150 {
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
            *host.checks_left.lock().unwrap() = Some(checks);
            let result = heap.define(&host, &mut budget, owner, key, data.into());
            *host.checks_left.lock().unwrap() = None;
            if result == Ok(true) {
                for key in keys.into_iter().chain([key]) {
                    assert!(heap.own(&host, &mut budget, owner, key).unwrap().is_some());
                }
                assert_eq!(host.requests.load(Relaxed), 1);
                committed = true;
                break;
            }
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(budget.status::<Infallible>(), Err(Fault::Cancelled));
            assert_eq!(heap.slot_count().unwrap(), count);
            let mut probe = Budget::new(&policy);
            assert!(heap.own(&host, &mut probe, owner, key).unwrap().is_none());
            for key in keys {
                assert!(heap.own(&host, &mut probe, owner, key).unwrap().is_some());
            }
            assert_eq!(host.requests.load(Relaxed), 1);
        }
        assert!(committed);
    }
}

/// Linking a second private field must reject a changed write view and
/// cancellation before publication. A retry keeps the first field and
/// consumes exactly one slot from the original reservation.
#[test]
fn private_link_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
        let owner = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let [first, second] = [0, 1].map(|_| {
            let symbol = heap.create_symbol(&host, &mut budget, None).unwrap();
            PrivateId::new(symbol.index()).unwrap()
        });
        let old = PrivateElement::Field(Value::Null);
        let new = PrivateElement::Field(Value::Object(owner));
        assert_eq!(
            heap.add_private_field(&host, &mut budget, owner, first, Value::Null),
            Ok(true)
        );
        let memory = budget.used(Resource::MemoryBytes);
        for delta in [-1, 1] {
            host.slot_write.store(delta, Relaxed);
            let result =
                heap.add_private_field(&host, &mut budget, owner, second, Value::Object(owner));
            host.slot_write.store(0, Relaxed);
            assert_eq!(result, Err(Fault::Capacity));
            assert_eq!(heap.slot_count(), Ok(4));
            assert_eq!(heap.private(&host, &mut budget, owner, second), Ok(None));
        }
        // The same lookup precedes insertion. Cancellation immediately
        // after it must still prevent publication.
        *host.checks_left.lock().unwrap() = Some(usize::MAX);
        assert_eq!(heap.private(&host, &mut budget, owner, second), Ok(None));
        let lookup = usize::MAX - host.checks_left.lock().unwrap().take().unwrap();
        for cut in 0..=lookup {
            let mut attempt = Budget::new(&policy);
            let host = Provider::default();
            let mut heap = ready(heap.duplicate(&host, &mut attempt)).unwrap();
            ready(heap.reserve(&host, &mut attempt, 1, 0)).unwrap();
            *host.checks_left.lock().unwrap() = Some(cut);
            let result =
                heap.add_private_field(&host, &mut attempt, owner, second, Value::Object(owner));
            *host.checks_left.lock().unwrap() = None;
            assert_eq!(
                heap.private(&host, &mut budget, owner, first),
                Ok(Some(old))
            );
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(attempt.status::<Infallible>(), Err(Fault::Cancelled));
            assert_eq!(heap.slot_count(), Ok(4));
            assert_eq!(heap.private(&host, &mut budget, owner, second), Ok(None));
        }
        assert_eq!(
            heap.add_private_field(&host, &mut budget, owner, second, Value::Object(owner)),
            Ok(true)
        );
        assert_eq!(
            heap.private(&host, &mut budget, owner, first),
            Ok(Some(old))
        );
        assert_eq!(
            heap.private(&host, &mut budget, owner, second),
            Ok(Some(new))
        );
        assert_eq!(heap.slot_count(), Ok(5));
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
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

/// Copying into unpublished storage needs only cancellation. Short
/// destinations fail before work begins, and cancellation between chunks
/// keeps the suffix untouched and releases the provisional memory charge.
#[test]
fn interrupt_provisional_copy() {
    struct Signal(AtomicUsize);

    impl Cancellation for Signal {
        fn is_cancelled(&self) -> bool {
            self.0.fetch_add(1, Relaxed) >= 2
        }
    }

    let source = [42u8; 257];
    for policy in [Policy::default(), Policy::permissive()] {
        let signal = Signal(AtomicUsize::new(0));
        let mut budget = Budget::new(&policy);
        let mut memory = budget
            .reserve_live(&signal, live::MemoryBytes, source.len())
            .unwrap();
        let mut target = [0; 257];
        let short: Result<_, Fault<Infallible>> =
            copy(&signal, &mut memory, &source, &mut target[..256]);
        assert_eq!(short, Err(Fault::Capacity));
        assert_eq!(target, [0; 257]);
        assert_eq!(memory.used(Resource::Fuel), 0);

        let cancelled: Result<_, Fault<Infallible>> =
            copy(&signal, &mut memory, &source, &mut target);
        assert_eq!(cancelled, Err(Fault::Cancelled));
        assert_eq!(target[..256], source[..256]);
        assert_eq!(target[256], 0);
        drop(memory);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Fuel), 256);
        assert_eq!(budget.status::<Infallible>(), Err(Fault::Cancelled));
    }
}

/// A short final chunk consumes only its own fuel and cannot write
/// beyond the charged prefix, even when the destination is longer.
#[test]
fn exact_copy_meter() {
    let source = [9u8; 257];
    for mut policy in [Policy::default(), Policy::permissive()] {
        for fuel in [0, 256, 257] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut budget = Budget::new(&policy);
            let mut target = [0; 258];
            let result: Result<(), Fault<Infallible>> =
                copy(&Provider::default(), &mut budget, &source, &mut target);
            if fuel == 257 {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            }
            assert_eq!(budget.used(Resource::Fuel), fuel);
            assert_eq!(target[..fuel], source[..fuel]);
            assert!(target[fuel..].iter().all(|byte| *byte == 0));
        }
    }
}

/// A changed mutable view or cancellation on any poll leaves the array short
/// and its deleted index absent. Retry reuses the full arena under both presets.
#[test]
fn refill_rechecks_storage_and_cancellation() {
    const INDICES: [u32; 4] = [0, 1, 2, 3];
    for policy in [Policy::default(), Policy::permissive()] {
        let prepare = || {
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 1 + 2 * INDICES.len(), INDICES.len())).unwrap();
            let short = ObjectKind::Array {
                length: 1,
                writable: true,
            };
            let array = heap.create_object(&host, &mut budget, short, None).unwrap();
            let data = Descriptor::data(Value::Object(array));
            // Refill between two holes while the first element remains live.
            let [_, _, key, _] = INDICES.map(|index| {
                let key =
                    PropertyKey::String(heap.intern_index(&host, &mut budget, index).unwrap());
                assert_eq!(
                    heap.define(&host, &mut budget, array, key, data.into()),
                    Ok(true)
                );
                key
            });
            ready(heap.collect(&host, &mut budget)).unwrap();
            assert_eq!(
                heap.set_array_length(&host, &mut budget, array, 1),
                Ok(true)
            );
            (host, budget, heap, short, array, key, data)
        };
        let (host, mut budget, mut heap, short, array, key, data) = prepare();
        let requests = host.requests.load(Relaxed);
        let memory = budget.used(Resource::MemoryBytes);
        let slots = heap.slot_count().unwrap();
        for delta in [-1, 1] {
            host.slot_write.store(delta, Relaxed);
            let result = heap.define(&host, &mut budget, array, key, data.into());
            host.slot_write.store(0, Relaxed);
            assert_eq!(result, Err(Fault::Capacity));
            assert_eq!(heap.kind(array), Ok(short));
            assert!(heap.own(&host, &mut budget, array, key).unwrap().is_none());
        }
        *host.checks_left.lock().unwrap() = Some(usize::MAX);
        assert_eq!(
            heap.define(&host, &mut budget, array, key, data.into()),
            Ok(true)
        );
        let polls = usize::MAX - host.checks_left.lock().unwrap().take().unwrap();
        assert!(polls > 0);
        assert_eq!(
            heap.set_array_length(&host, &mut budget, array, 1),
            Ok(true)
        );
        for cut in 0..polls {
            // Cancellation latches on the payer. Each cutoff needs a fresh arena.
            let (host, mut attempt, mut heap, short, array, key, data) = prepare();
            *host.checks_left.lock().unwrap() = Some(cut);
            let result = heap.define(&host, &mut attempt, array, key, data.into());
            *host.checks_left.lock().unwrap() = None;
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(attempt.status::<Infallible>(), Err(Fault::Cancelled));
            assert_eq!(heap.kind(array), Ok(short));
            assert!(
                heap.own(&host, &mut Budget::new(&policy), array, key)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(heap.slot_count(), Ok(slots));
            assert_eq!(host.requests.load(Relaxed), requests);
            assert_eq!(attempt.used(Resource::MemoryBytes), memory);
        }
        assert_eq!(
            heap.define(&host, &mut budget, array, key, data.into()),
            Ok(true)
        );
        let actual = heap.own(&host, &mut budget, array, key).unwrap().unwrap();
        assert!(matches!(actual.kind, Kind::Data { value: Value::Object(id), .. } if id == array));
        assert_eq!(heap.slot_count(), Ok(slots));
        assert_eq!(host.requests.load(Relaxed), requests);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Metadata for one object kind must not increase every heap allocation.
/// Slot width also contributes to the trusted snapshot memory balance.
#[test]
fn compact_slots() {
    const MAX_SLOT_BYTES: usize = 80;
    assert!(size_of::<HeapSlot>() <= MAX_SLOT_BYTES);
}

/// Neither host destructor can interrupt the transfer of the two live charges.
#[test]
fn retire_after_publication() {
    for collect in [false, true] {
        let mut expected = None;
        for (slots, units) in [(false, false), (true, false), (false, true)] {
            let host = Provider::default();
            let mut budget = Budget::new(&Policy::default());
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 4, 4)).unwrap();
            let name = heap.intern(&host, &mut budget, &[42]).unwrap();
            host.retire_slots.store(slots, Relaxed);
            host.retire_units.store(units, Relaxed);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if collect {
                    ready(heap.collect(&host, &mut budget))
                } else {
                    ready(heap.reserve(&host, &mut budget, 32, 32))
                }
            }));
            if !slots && !units {
                result.unwrap().unwrap();
                expected = Some(budget.used(Resource::MemoryBytes));
            } else {
                result.unwrap_err();
            }
            assert_eq!(Some(budget.used(Resource::MemoryBytes)), expected);
            assert_eq!(heap.string(name).unwrap(), [42]);
            ready(heap.collect(&host, &mut budget)).unwrap();
        }
    }
}

/// Scratch growth can retire its previous buffer before returning a new
/// cursor. Unwinding must leave the previous cursor and all scratch funded.
#[test]
fn retire_key_storage() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 4, 4)).unwrap();
    let key = PropertyKey::String(heap.intern(&host, &mut budget, &[42]).unwrap());
    let bytes = budget.used(Resource::MemoryBytes);
    let mut builder = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    ready(builder.push(&host, &mut budget, &mut heap, key)).unwrap();
    host.retire_slots.store(true, Relaxed);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ready(builder.push(&host, &mut budget, &mut heap, key))
    }));
    result.unwrap_err();
    ready(builder.push(&host, &mut budget, &mut heap, key)).unwrap();
    let mut keys = builder.keys();
    for expected in [Some(key), Some(key), None] {
        assert_eq!(keys.next(&host, &mut budget, &heap), Ok(expected));
    }
    host.retire_slots.store(true, Relaxed);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        keys.release(&mut budget, &mut heap)
    }));
    result.unwrap_err();
    assert!(!heap.has_work());
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    ready(heap.collect(&host, &mut budget)).unwrap();
}
