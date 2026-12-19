#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_heap::{ClassField, Heap, ObjectKind, OwnedHeap, Render, Strings};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_string_index::{Index, Placement, Probe, Roots, SearchRow};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::{PropertyKey, StringId, Value};

struct Signal(bool);
impl jillclimb_policy::Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.0
    }
}

struct Fill<'a>(&'a [u16]);

impl Render<Local> for Fill<'_> {
    async fn render(
        self,
        _: &Local,
        _: &mut Budget,
        _: Strings<'_>,
        dest: Option<&mut [u16]>,
    ) -> Result<usize, Fault<TryReserveError>> {
        if let Some(dest) = dest {
            assert!(dest.iter().all(|&unit| unit == 0));
            dest[..self.0.len()].copy_from_slice(self.0);
        }
        Ok(self.0.len())
    }
}

// Each terminal cutoff needs its own storage payer. Exclude fixture setup
// from the measured fuel while retaining the receiving account's live charge.
fn funded_copy(heap: &Heap<Local>, policy: &Policy) -> (OwnedHeap<Local>, OwnedBudget) {
    let mut meter = Budget::new(policy);
    let copy = ready(heap.duplicate(&Local, meter.host_setup().budget())).unwrap();
    (copy, meter)
}

fn colliding_strings() -> (Vec<u16>, Vec<u16>) {
    // Both hashes are 0xf4b0f96e.
    let mut first = vec![0xd800; 300];
    let mut second = first.clone();
    first.extend([0, 46843, 48060]);
    second.extend([1, 4822, 42898]);
    (first, second)
}

/// A decoded operand must match the entire stored spelling, even on a
/// full hash collision. Lookup needs only cancellation and meters both scans.
#[test]
fn decoded_operand_probes() {
    let (a, b) = colliding_strings();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, a.len() + b.len())).unwrap();
        let first = heap.intern(&Local, &mut budget, &a).unwrap();
        let view = heap.strings().unwrap();
        assert_eq!(
            view.find_iter(&Signal(false), &mut budget, b.iter().copied()),
            Ok(None)
        );
        // This shorter spelling has the same full hash too.
        assert_eq!(
            view.find_iter(&Signal(false), &mut budget, [16105, 55216].into_iter()),
            Ok(None)
        );
        let second = heap.intern(&Local, &mut budget, &b).unwrap();
        let view = heap.strings().unwrap();
        assert_ne!(first, second);
        assert_eq!(
            view.find_iter(&Signal(false), &mut budget, a.iter().copied()),
            Ok(Some(first))
        );
        assert_eq!(
            view.find_iter(&Signal(true), &mut budget, b.iter().copied()),
            Err(Fault::Cancelled)
        );
        let exact = 2 * b.len() + 1;
        for fuel in [0, b.len(), exact - 1, exact] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut meter = Budget::new(&policy);
            let outcome = view.find_iter(&Signal(false), &mut meter, b.iter().copied());
            if fuel == exact {
                assert_eq!(outcome, Ok(Some(second)));
            } else {
                assert_eq!(outcome, Err(Fault::Exhausted(Resource::Fuel)));
            }
            assert_eq!(meter.used(Resource::Fuel), fuel);
        }
        assert_eq!(heap.slot_count().unwrap(), 2);
    }
}

/// A hash belongs to the decoded units alone. After a miss, an equal
/// key in a new view takes precedence over insertion, even on collision.
#[test]
fn staged_spelling_rechecks_the_current_index() {
    let (a, b) = colliding_strings();
    let bytes: Vec<_> = b.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    assert!(EncodedUnits::from_le_bytes(&bytes[1..]).is_none());
    let text = EncodedUnits::from_le_bytes(&bytes).unwrap();
    assert!(text.units().rev().eq(b.iter().copied().rev()));

    let id = StringId::new(0);
    let work = |_| Ok::<_, Fault<std::convert::Infallible>>(());
    assert_eq!(size_of::<Index>(), 60);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<jillclimb_heap::HeapSlot>(), 80);
    let mut roots = Roots::EMPTY;
    let Placement::Vacant(vacancy) =
        Index::search(None, &a, roots, |_| SearchRow::Missing, work).unwrap()
    else {
        panic!("empty index");
    };
    let (index, _) = roots.bind(id, vacancy, a.len(), a.len()).unwrap();
    let miss = || {
        let Probe::Copy(spelling) =
            Index::probe(text, roots, |_| SearchRow::String(&index, &a), work).unwrap()
        else {
            panic!("collision reported as a match");
        };
        spelling
    };
    let mut short = [0x1234];
    assert!(matches!(
        miss().stage(&mut short, Roots::EMPTY, |_| SearchRow::Missing, work),
        Err(Fault::Capacity)
    ));
    assert_eq!(short, [0x1234]);
    let mut dest = vec![0; b.len()];
    let result = miss().stage(&mut dest, roots, |_| SearchRow::String(&index, &b), work);
    assert!(matches!(result, Ok(Placement::Existing(key)) if key == id));
    assert_eq!(dest, b);
}

/// Faults while hashing, staging or rechecking a colliding literal leave
/// the prefix and identity intact. The operation requires only cancellation.
#[test]
fn interrupted_literal_can_be_retried() {
    let (a, b) = colliding_strings();
    let bytes: Vec<_> = b.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    let text = EncodedUnits::from_le_bytes(&bytes).unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, a.len() + b.len())).unwrap();
        let first = heap.intern(&Local, &mut budget, &a).unwrap();
        let (mut copy, mut stopped) = funded_copy(&heap, &policy);
        for signal in [Signal(true), Signal(false)] {
            assert_eq!(
                copy.intern_literal(&signal, &mut stopped, text),
                Err(Fault::Cancelled)
            );
        }
        for fuel in [0, b.len(), 2 * b.len(), 3 * b.len()] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let (mut heap, mut meter) = funded_copy(&heap, &policy);
            assert_eq!(
                heap.intern_literal(&Signal(false), &mut meter, text),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            assert_eq!(heap.slot_count().unwrap(), 1);
            assert_eq!(heap.string(first).unwrap(), a);
        }
        let second = heap
            .intern_literal(&Signal(false), &mut budget, text)
            .unwrap();
        assert_ne!(second, first);
        assert_eq!(heap.string(second).unwrap(), b);
        assert_eq!(
            heap.intern_literal(&Signal(false), &mut budget, text),
            Ok(second)
        );
        assert_eq!(heap.slot_count().unwrap(), 2);
    }
}

/// A length claim cannot authorize a match when either the implicit key or
/// the ordinary hash input is truncated or overlong.
#[test]
fn inconsistent_operand_lengths() {
    #[derive(Clone)]
    struct Reported {
        units: std::ops::Range<u16>,
        bounds: (usize, Option<usize>),
    }

    impl Iterator for Reported {
        type Item = u16;

        fn next(&mut self) -> Option<u16> {
            self.units.next()
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            self.bounds
        }
    }

    impl ExactSizeIterator for Reported {}

    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 1, 2)).unwrap();
    let first = heap.intern(&Local, &mut budget, &[0, 1]).unwrap();
    let view = heap.strings().unwrap();
    for (length, end) in [(1, 0), (1, 2), (2, 1), (2, 3)] {
        let units = Reported {
            units: 0..end,
            bounds: (length, Some(length)),
        };
        assert_eq!(
            view.find_iter(&Local, &mut budget, units),
            Err(Fault::InvalidState)
        );
    }
    // Neither lookup nor insertion may panic on inconsistent host bounds.
    for upper in [None, Some(3)] {
        let units = Reported {
            units: 0..2,
            bounds: (2, upper),
        };
        assert_eq!(
            heap.strings()
                .unwrap()
                .find_iter(&Local, &mut budget, units.clone()),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.intern_iter(&Local, &mut budget, units),
            Err(Fault::InvalidState)
        );
    }
    let view = heap.strings().unwrap();
    assert_eq!(view.find_iter(&Local, &mut budget, 0..2), Ok(Some(first)));
    assert_eq!(heap.slot_count().unwrap(), 1);
}

/// Insertion-order identities survive radix branches and collisions
/// with non-string records interspersed. Repeated lookups cost finite fuel.
#[test]
fn interleaved() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let mut ids = Vec::new();
        let mut seed = 0x04bdu16;
        for _ in 0..4096 {
            seed = seed.wrapping_mul(109).wrapping_add(17);
            let text = [0xd800, seed, 0xdc00];
            ready(heap.reserve(&host, &mut budget, 2, text.len())).unwrap();
            assert_eq!(heap.find(&host, &mut budget, &text).unwrap(), None);
            let id = heap.intern(&host, &mut budget, &text).unwrap();
            heap.create_symbol(&host, &mut budget, Some(id)).unwrap();
            ids.push((text, id));
        }
        ready(heap.reserve(&host, &mut budget, 1, 3)).unwrap();
        let slots = heap.slot_count().unwrap();
        for (text, id) in ids {
            assert_eq!(heap.intern(&host, &mut budget, &text).unwrap(), id);
            assert_eq!(heap.string(id).unwrap(), text);
        }
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
}

/// All 4,096 pairs differing only above bit 9 must remain searchable
/// within the ordinary budget, including pairs with unpaired surrogates.
#[test]
fn high_utf16_bits() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 4096, 8192)).unwrap();
    let mut entries = Vec::new();
    for left in 0..64u16 {
        for right in 0..64u16 {
            let text = [left << 10, right << 10];
            let id = heap.intern(&host, &mut budget, &text).unwrap();
            entries.push((text, id));
        }
    }
    for (text, id) in entries {
        assert_eq!(heap.find(&host, &mut budget, &text), Ok(Some(id)));
        assert_eq!(heap.string(id).unwrap(), text);
    }
}

/// Repeated UTF-16 units, including lone surrogates, are distinct keys.
/// A short prefix must stay searchable with many similar pairs in the index.
#[test]
fn repeated_units_and_prefixed_keys() {
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(500_000));
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let range = 0xc800u16..0xe800;
    let count = range.len();
    ready(heap.reserve(&Local, &mut budget, count * 2, count * 5)).unwrap();
    let mut entries = Vec::new();
    for unit in range {
        let plain = heap.intern(&Local, &mut budget, &[unit, unit]).unwrap();
        let marked = heap.intern(&Local, &mut budget, &[37, unit, unit]).unwrap();
        assert_ne!(plain, marked);
        entries.push((unit, plain, marked));
    }
    assert_eq!(
        heap.slot_count().unwrap(),
        u32::try_from(count * 2).unwrap()
    );
    for (unit, plain, marked) in entries {
        assert_eq!(
            heap.find(&Local, &mut budget, &[unit, unit]).unwrap(),
            Some(plain)
        );
        assert_eq!(
            heap.find(&Local, &mut budget, &[37, unit, unit]).unwrap(),
            Some(marked)
        );
        assert_eq!(heap.string(plain).unwrap(), [unit, unit]);
        assert_eq!(heap.string(marked).unwrap(), [37, unit, unit]);
    }
}

/// Equal hashes and lengths cannot hide a difference in a later chunk.
/// A failed metered lookup leaves the old root intact.
#[test]
fn hash_collision() {
    let host = Local;
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let (first, second) = colliding_strings();
    ready(heap.reserve(&host, &mut budget, 2, 606)).unwrap();
    let a = heap.intern(&host, &mut budget, &first).unwrap();
    let b = heap.intern(&host, &mut budget, &second).unwrap();
    assert_ne!(a, b);
    policy.set(Resource::Fuel, Limit::Finite(304));
    assert!(matches!(
        heap.find(&host, &mut Budget::new(&policy), &first),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(heap.find(&host, &mut budget, &first).unwrap(), Some(a));
    assert_eq!(heap.find(&host, &mut budget, &second).unwrap(), Some(b));
}

/// Interrupting the async writer or its collision checks must not publish
/// partial text. A retry sees clean scratch space and finds the original key.
#[test]
fn interrupted_render() {
    let (left, right) = colliding_strings();
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 3, 3 * left.len())).unwrap();
    let id = heap.intern(&Local, &mut budget, &left).unwrap();
    let other = heap.intern(&Local, &mut budget, &right).unwrap();
    let slots = heap.slot_count().unwrap();
    let len = left.len();
    let short = ready(heap.create_string_async(&Local, &mut budget, len, Fill(&right[..len - 1])));
    assert_eq!(short, Err(Fault::InvalidState));
    // One admission, clear and hash the text, then compare both candidates.
    let cost = 1 + 2 * len + 2 * (1 + len);
    for limit in [0, 1, len + 1, 2 * len + 1, cost - 1, cost] {
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let (mut heap, mut attempt) = funded_copy(&heap, &policy);
        let result = ready(heap.create_string_async(&Local, &mut attempt, len, Fill(&left)));
        if limit == cost {
            assert_eq!(result, Ok(id));
            assert_eq!(attempt.used(Resource::Fuel), cost);
        } else {
            assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
        }
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(heap.string(other).unwrap(), right);
    }
}

/// Incremental hashing preserves canonical identity across growth and
/// distinguishes colliding strings even when their prefixes differ.
#[test]
fn prefix_hash_collision() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let (first, second) = colliding_strings();
    ready(heap.reserve(&host, &mut budget, 2, 603)).unwrap();
    let a = heap.intern(&host, &mut budget, &first).unwrap();
    let prefix = heap.intern(&host, &mut budget, &second[..300]).unwrap();
    ready(heap.reserve(&host, &mut budget, 2, 3)).unwrap();
    let duplicate = heap
        .write_string(&host, &mut budget, Some(prefix), 3, |_, suffix, _| {
            suffix.copy_from_slice(&first[300..]);
            Ok(3)
        })
        .unwrap();
    assert_eq!(duplicate, a);
    let longer = heap
        .write_string(&host, &mut budget, Some(prefix), 1, |_, suffix, _| {
            suffix[0] = second[300];
            Ok(1)
        })
        .unwrap();
    let b = heap
        .write_string(&host, &mut budget, Some(longer), 2, |_, suffix, _| {
            suffix.copy_from_slice(&second[301..]);
            Ok(2)
        })
        .unwrap();
    assert_ne!(b, a);
    assert_eq!(heap.find(&host, &mut budget, &first), Ok(Some(a)));
    assert_eq!(heap.find(&host, &mut budget, &second), Ok(Some(b)));
    assert_eq!(heap.string(prefix).unwrap(), &first[..300]);
    assert!(matches!(
        heap.write_string(&host, &mut budget, Some(prefix), 0, |_, _, _| Ok(0)),
        Err(Fault::InvalidState)
    ));
}

/// A colliding key is distinct even when the search compares a shared
/// prefix. No partial comparison may publish or replace the original ID.
#[test]
fn colliding_prefixes_preserve_identity_at_every_fuel_cut() {
    // The first two units of either key give the polynomial state 0x12ca9fcd.
    let left = [41727, 16531, 0xd801];
    let right = [0, 0xd800, 0xd801];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&host, &mut budget, 4, 9)).unwrap();
        let a = heap.intern(&host, &mut budget, &left).unwrap();
        assert_eq!(heap.find(&host, &mut budget, &right), Ok(None));
        let b = heap.intern(&host, &mut budget, &right).unwrap();
        assert_ne!(a, b);
        let prefix = heap.intern(&host, &mut budget, &left[..2]).unwrap();
        let append = |heap: &mut Heap<Local>, budget: &mut Budget| {
            heap.write_string(&host, budget, Some(prefix), 1, |_, tail, _| {
                tail[0] = left[2];
                Ok(1)
            })
        };

        let before = budget.used(Resource::Fuel);
        assert_eq!(append(&mut heap, &mut budget), Ok(a));
        let cost = budget.used(Resource::Fuel) - before;
        assert!(cost > 0);
        for limit in 0..=cost {
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(limit));
            let (mut heap, mut attempt) = funded_copy(&heap, &limited);
            let result = append(&mut heap, &mut attempt);
            if limit < cost {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert_eq!(
                    heap.find(&host, &mut attempt, &[0xd801]),
                    Err(Fault::Exhausted(Resource::Fuel))
                );
            } else {
                assert_eq!(result, Ok(a));
            }
            assert!(attempt.used(Resource::Fuel) <= limit);
            assert_eq!(heap.slot_count(), Ok(3));
            assert!(heap.strings().unwrap().can_extend(prefix));
        }
        assert_eq!(heap.find(&host, &mut budget, &left), Ok(Some(a)));
        assert_eq!(heap.find(&host, &mut budget, &right), Ok(Some(b)));
    }
}

/// Discarding a field initializer also discards its new name. Reusing
/// those slots preserves an outer property-key frame and its old name.
#[test]
fn staged_root() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 8, 6)).unwrap();
    let closure = |function| ObjectKind::Function {
        program: 0,
        function,
        environment: 0,
        home: None,
    };
    let class = heap
        .create_object(&host, &mut budget, closure(0), None)
        .unwrap();
    let name = heap.intern(&host, &mut budget, &[97, 98]).unwrap();
    let key = PropertyKey::String(name);
    assert!(
        heap.define(&host, &mut budget, class, key, Partial::value(Value::Null))
            .unwrap()
    );
    let mut frame = ready(jillclimb_heap::snapshot_keys(
        &host,
        &mut budget,
        &mut heap,
        class,
        &[],
    ))
    .unwrap();
    for (label, valid) in [(99, false), (100, true)] {
        let mut batch = heap.batch();
        let key = batch.intern(&host, &mut budget, &[label, 98]).unwrap();
        let initializer = batch
            .create_object(&host, &mut budget, closure(1), None)
            .unwrap();
        let field = ClassField {
            class,
            key: PropertyKey::String(key),
            initializer,
        };
        assert_eq!(
            batch
                .commit_field(&host, &mut budget, field, |_| valid)
                .is_ok(),
            valid
        );
        assert_eq!(
            heap.find(&host, &mut budget, &[label, 98]).unwrap(),
            valid.then_some(key)
        );
    }
    assert_eq!(heap.find(&host, &mut budget, &[99, 98]).unwrap(), None);
    assert_eq!(
        heap.find(&host, &mut budget, &[97, 98]).unwrap(),
        Some(name)
    );
    assert_eq!(frame.next(&host, &mut budget, &heap).unwrap(), Some(key));
    frame.release(&mut budget, &mut heap).unwrap();
}

/// Rollback permits reuse of a key slot. Registry searches meter each
/// candidate from the physical key, or from zero for implicit units.
#[test]
fn registered_key_order() {
    let host = Local;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 6, 4)).unwrap();
        let old = heap.intern(&host, &mut budget, &[30, 31]).unwrap();
        let first = heap.registered_symbol(&host, &mut budget, old).unwrap();
        let unit = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
        let second = heap.registered_symbol(&host, &mut budget, unit).unwrap();
        let discarded = {
            let mut batch = heap.batch();
            let key = batch.intern(&host, &mut budget, &[30, 32]).unwrap();
            batch.registered_symbol(&host, &mut budget, key).unwrap();
            key
        };
        let new = heap.intern(&host, &mut budget, &[30, 33]).unwrap();
        assert_eq!(new, discarded);
        assert_eq!(
            heap.find_registered_symbol(&host, &mut budget, new),
            Ok(None)
        );
        heap.create_symbol(&host, &mut budget, Some(new)).unwrap();
        let third = heap.registered_symbol(&host, &mut budget, new).unwrap();
        // One admission charge plus each visited slot through the match.
        for (key, id, fuel) in [(old, first, 3), (unit, second, 4), (new, third, 4)] {
            policy.set(Resource::Fuel, Limit::Finite(fuel - 1));
            assert!(matches!(
                heap.find_registered_symbol(&host, &mut Budget::new(&policy), key),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut exact = Budget::new(&policy);
            assert_eq!(
                heap.find_registered_symbol(&host, &mut exact, key),
                Ok(Some(id))
            );
            assert_eq!(exact.used(Resource::Fuel), fuel);
        }
    }
}

/// Interning meters one copy and one hash of the initialized UTF-16 units,
/// even when the UTF-8 input reserves a longer tail. Failure publishes nothing.
#[test]
fn exact_copy_budget() {
    let text = "a💡é".repeat(70);
    let units: Vec<_> = text.encode_utf16().collect();
    let fuel = 1 + 2 * units.len();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, 2 * text.len())).unwrap();
        policy.set(Resource::Fuel, Limit::Finite(fuel - 1));
        let (mut heap, mut short) = funded_copy(&heap, &policy);
        assert_eq!(
            heap.intern_str(&Local, &mut short, &text),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(heap.slot_count().unwrap(), 0);
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let (mut heap, mut exact) = funded_copy(&heap, &policy);
        let id = heap.intern_str(&Local, &mut exact, &text).unwrap();
        assert_eq!(exact.used(Resource::Fuel), fuel);
        assert_eq!(heap.string(id).unwrap(), units);

        // A borrowed spelling needs one hash, one root visit and one
        // comparison. An arbitrary iterator must also fill the scratch tail.
        let borrowed = fuel + 1;
        policy.set(Resource::Fuel, Limit::Finite(borrowed - 1));
        let (mut copy, mut short) = funded_copy(&heap, &policy);
        assert_eq!(
            copy.intern(&Local, &mut short, &units),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        policy.set(Resource::Fuel, Limit::Finite(borrowed));
        let (mut heap, mut exact) = funded_copy(&heap, &policy);
        assert_eq!(heap.intern(&Local, &mut exact, &units).unwrap(), id);
        assert_eq!(exact.used(Resource::Fuel), borrowed);
        let duplicate = borrowed + units.len();
        policy.set(Resource::Fuel, Limit::Finite(duplicate));
        let (mut heap, mut exact) = funded_copy(&heap, &policy);
        assert_eq!(
            heap.intern_iter(&Local, &mut exact, units.iter().copied())
                .unwrap(),
            id
        );
        assert_eq!(exact.used(Resource::Fuel), duplicate);
        assert_eq!(heap.slot_count().unwrap(), 1);
    }
}

/// Insertion can fail partway through copying a colliding spelling. The
/// checked reservation, original key and first terminal cause must survive.
#[test]
fn borrowed_spelling_commits_only_after_the_last_copy() {
    let (a, b) = colliding_strings();
    let signal = Signal(false);
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, 2 * a.len())).unwrap();
        let first = heap.intern(&signal, &mut budget, &a).unwrap();
        // Admission and one index visit, then a hash, comparison and copy.
        let required = 2 + 3 * b.len();
        policy.set(Resource::Fuel, Limit::Finite(required - 1));
        let (mut copy, mut short) = funded_copy(&heap, &policy);
        assert_eq!(
            copy.intern(&signal, &mut short, &b),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(
            copy.intern(&Signal(true), &mut short, &a),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(copy.slot_count().unwrap(), 1);
        let (mut heap, mut budget) = funded_copy(&copy, budget.policy());
        assert_eq!(heap.find(&Local, &mut budget, &b), Ok(None));
        assert_eq!(heap.intern(&signal, &mut budget, &a), Ok(first));
        policy.set(Resource::Fuel, Limit::Finite(required));
        let (mut heap, mut exact) = funded_copy(&heap, &policy);
        let second = heap.intern(&signal, &mut exact, &b).unwrap();
        assert_ne!(first, second);
        assert_eq!(exact.used(Resource::Fuel), required);
        assert_eq!(heap.string(first).unwrap(), a);
        assert_eq!(heap.string(second).unwrap(), b);
        let (mut heap, mut budget) = funded_copy(&heap, budget.policy());
        assert_eq!(heap.intern(&signal, &mut budget, &a), Err(Fault::Capacity));
        assert_eq!(heap.slot_count().unwrap(), 2);
    }
}

/// A short or overlong iterator cannot publish data or reveal its discarded
/// writes to the next suffix writer, even one that only fills part of the tail.
#[test]
fn discarded_units_are_private() {
    struct ClaimsTwo(std::ops::Range<u16>);

    impl Iterator for ClaimsTwo {
        type Item = u16;

        fn next(&mut self) -> Option<u16> {
            self.0.next()
        }

        fn size_hint(&self) -> (usize, Option<usize>) {
            (2, Some(2))
        }
    }

    impl ExactSizeIterator for ClaimsTwo {}

    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 2, 4)).unwrap();
        let prefix = heap.intern(&Local, &mut budget, &[97, 0xd800]).unwrap();
        for n in [1, 3] {
            assert_eq!(
                heap.intern_iter(&Local, &mut budget, ClaimsTwo(1..1 + n)),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count().unwrap(), 1);
            assert_eq!(heap.find(&Local, &mut budget, &[1, 2]).unwrap(), None);
        }
        let id = heap
            .write_string(&Local, &mut budget, Some(prefix), 2, |_, tail, _| {
                assert_eq!(tail, [0, 0]);
                tail[0] = 0xdc00;
                Ok(2)
            })
            .unwrap();
        assert_eq!(heap.string(prefix).unwrap(), [97, 0xd800]);
        assert_eq!(heap.string(id).unwrap(), [97, 0xd800, 0xdc00, 0]);
    }
}

/// An exact-length producer cannot publish a short write or expose discarded
/// data. A fresh producer can reuse the entire reservation after either error.
#[test]
fn generated_units_are_private_until_complete() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&Local, &mut budget, 1, 2)).unwrap();
        for (units, error) in [(1, Fault::InvalidState), (3, Fault::Capacity)] {
            let result = heap.generate_string(&Local, &mut budget, None, 2, |_, output, budget| {
                for _ in 0..units {
                    budget.charge(&Local, Resource::Fuel, 1)?;
                    output.push(0xffff).map_err(Fault::widen)?;
                }
                Ok(())
            });
            assert_eq!(result, Err(error));
            assert_eq!(heap.slot_count().unwrap(), 0);
        }
        let before = budget.used(Resource::Fuel);
        let id = heap
            .generate_string(&Local, &mut budget, None, 2, |_, output, budget| {
                budget.charge(&Local, Resource::Fuel, 2)?;
                output.push(0xd800).map_err(Fault::widen)?;
                assert_eq!(output.remaining(), 1);
                output.push(0).map_err(Fault::widen)
            })
            .unwrap();
        assert_eq!(heap.string(id).unwrap(), [0xd800, 0]);
        // One admission, two writes, and two units of hashing.
        assert_eq!(budget.used(Resource::Fuel) - before, 5);
    }
}

/// Reusing an older prefix hash still compares the complete text and charges
/// every chunk of a new copy. No partial copy can advance the root or cursor.
#[test]
fn interleaved_prefix_at_every_fuel_cut() {
    let (left, right) = colliding_strings();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&Local, &mut budget, 4, 4 * right.len())).unwrap();
        let prefix = heap.intern(&Local, &mut budget, &right[..302]).unwrap();
        let old = heap.intern(&Local, &mut budget, &left).unwrap();
        let append = |heap: &mut Heap<Local>, budget: &mut Budget| {
            heap.generate_string(
                &Local,
                budget,
                Some(prefix),
                right.len(),
                |_, output, budget| {
                    assert_eq!(output.remaining(), 1);
                    budget.charge(&Local, Resource::Fuel, 1)?;
                    output.push(right[302]).map_err(Fault::widen)
                },
            )
        };
        assert_eq!(
            heap.generate_string(&Local, &mut budget, Some(prefix), 1, |_, _, _| Ok(())),
            Err(Fault::Capacity)
        );
        let before = budget.used(Resource::Fuel);
        let expected = append(&mut heap.batch(), &mut budget).unwrap();
        let cost = budget.used(Resource::Fuel) - before;
        assert_ne!(expected, old);
        assert!(cost >= 2 * 302);
        for fuel in 0..cost {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let (mut heap, mut attempt) = funded_copy(&heap, &policy);
            assert_eq!(
                append(&mut heap, &mut attempt),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            assert_eq!(heap.slot_count().unwrap(), 2);
            assert!(heap.strings().unwrap().can_extend(old));
        }
        policy.set(Resource::Fuel, Limit::Finite(cost));
        let (mut heap, mut exact) = funded_copy(&heap, &policy);
        let id = append(&mut heap, &mut exact).unwrap();
        assert_eq!(exact.used(Resource::Fuel), cost);
        let (mut heap, mut budget) = funded_copy(&heap, budget.policy());
        assert_eq!(id, expected);
        assert_eq!(append(&mut heap, &mut budget), Ok(id));
        assert_eq!(heap.slot_count().unwrap(), 3);
        assert_eq!(heap.string(prefix).unwrap(), &right[..302]);
        assert_eq!(heap.find(&Local, &mut budget, &left), Ok(Some(old)));
        assert_eq!(heap.find(&Local, &mut budget, &right), Ok(Some(id)));
    }
}

/// Even a producer that ignores a fuel stop during a bulk copy cannot
/// publish a partially initialized reservation. A retry overwrites every unit.
#[test]
fn interrupted_exact_copy_cannot_advance_the_cursor() {
    const CHUNK: usize = 256;
    const WIDTH: usize = CHUNK + 1;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&Local, &mut budget, 1, WIDTH)).unwrap();
        let result = heap.create_exact_string(&Local, &mut budget, WIDTH, |_, output, _| {
            let mut limited = Policy::permissive();
            limited.set(Resource::Fuel, Limit::Finite(CHUNK));
            let mut meter = Budget::new(&limited);
            let result = output.copy::<TryReserveError>(&Local, &mut meter, &[0xffff; WIDTH]);
            assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            assert_eq!(meter.used(Resource::Fuel), CHUNK);
            assert_eq!(output.remaining(), WIDTH);
            Ok(())
        });
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(heap.slot_count().unwrap(), 0);
        let id = heap
            .create_exact_string(&Local, &mut budget, WIDTH, |_, output, budget| {
                output.copy(&Local, budget, &[0xd800; WIDTH])
            })
            .unwrap();
        assert_eq!(heap.string(id).unwrap(), [0xd800; WIDTH]);
    }
}

/// Shared views can exhaust the split credit and fall back to a chain.
/// A host returning a newer row must not trap the search in a cycle.
#[test]
fn substituted_collision_backup_is_rejected() {
    use std::convert::Infallible;
    let mut text = [41727, 16531].repeat(8);
    text.extend([0, 0xd800]);
    text.extend([41727, 16531].repeat(256));
    let view = |i: usize| &text[2 * i..2 * i + 512];
    let mut rows: Vec<Index> = Vec::new();
    let mut roots = Roots::EMPTY;
    for i in 0..7 {
        let read = |id: StringId| {
            let at = usize::try_from(id.index()).unwrap();
            SearchRow::String(&rows[at], view(at))
        };
        let Placement::Vacant(vacancy) = Index::search(None, view(i), roots, read, |_| {
            Ok::<_, Fault<Infallible>>(())
        })
        .unwrap() else {
            panic!("distinct views");
        };
        let id = StringId::new(u32::try_from(i).unwrap());
        let (row, _) = roots.bind(id, vacancy, 0, 512).unwrap();
        assert!(row.parent().is_none());
        rows.push(row);
    }
    for substitute in [true, false] {
        let read = |id: StringId| {
            let at = usize::try_from(id.index()).unwrap();
            let at = if substitute && at == 5 { 6 } else { at };
            SearchRow::String(&rows[at], view(at))
        };
        let mut polls = 0;
        let result = Index::search(None, view(7), roots, read, |_| {
            polls += 1;
            if polls > 128 {
                return Err(Fault::<Infallible>::Capacity);
            }
            Ok(())
        });
        if substitute {
            assert!(polls <= 128, "cyclic collision chain");
            assert!(matches!(result, Err(Fault::InvalidState)));
        } else {
            assert!(matches!(result, Ok(Placement::Vacant(_))));
        }
    }
}
