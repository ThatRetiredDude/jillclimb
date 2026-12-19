#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;

use jillclimb_gc::{Gc, GcSlot};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp::{Flags, Slot, capacity, parse};
use jillclimb_regexp_exec::MatchStack;
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_result::{Found, List};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Cancelled;

impl jillclimb_policy::Host for Cancelled {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        true
    }
}

struct Fixture {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    input: StringId,
    receiver: ObjectId,
}

impl Fixture {
    fn new(text: &[u16], policy: &Policy) -> Self {
        Self::with_names(text, policy, &[])
    }

    fn with_names(text: &[u16], policy: &Policy, names: &[&str]) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let nroots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(
            &Local,
            &mut budget,
            nroots + 9 + names.len(),
            text.len() + 9 + names.iter().map(|name| name.len()).sum::<usize>(),
        ))
        .unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let prototype = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, prototype)
            .unwrap();
        heap.install_regexp(&Local, &mut budget, None).unwrap();
        let empty = heap.intern_str(&Local, &mut budget, "").unwrap();
        for name in names {
            heap.intern_str(&Local, &mut budget, name).unwrap();
        }
        let receiver = heap
            .batch()
            .commit_matcher(&Local, &mut budget, None, empty, empty, true)
            .unwrap();
        let input = heap.intern(&Local, &mut budget, text).unwrap();
        Self {
            heap,
            budget,
            input,
            receiver,
        }
    }

    fn matched(&mut self, source: &str, flags: &str) -> Result<ObjectId, Fault<TryReserveError>> {
        let last = MatchIndex::get(&Local, &mut self.budget, &mut self.heap, self.receiver)?;
        self.match_index(source, flags, last)
    }

    fn match_index(
        &mut self,
        source: &str,
        flags: &str,
        last: MatchIndex,
    ) -> Result<ObjectId, Fault<TryReserveError>> {
        let text = units(source);
        let flags = Flags::parse(&units(flags)).unwrap();
        let mut slots = vec![Slot::default(); capacity(text.len()).unwrap()];
        let step = || Ok::<(), Infallible>(());
        let pattern = parse(&text, flags, &mut slots, step).unwrap();
        let mut stack = MatchStack::new(&Local, &mut self.budget)?;
        let found = ready(Found::search(
            &Local,
            &mut stack,
            &mut self.heap,
            Value::String(self.input),
            pattern,
            0,
        ))?
        .expect("expected successful match");
        let pending = ready(found.prepare(&Local, last))?;
        drop((slots, stack));
        pending.commit(&Local, &mut self.budget)
    }

    fn descriptor(&self, id: ObjectId, key: &str) -> Option<Descriptor> {
        // Observation must also work after a terminal budget failure.
        let mut observer = Budget::new(&Policy::default());
        let key = self
            .heap
            .find(&Local, &mut observer, &units(key))
            .unwrap()?;
        self.heap
            .own(&Local, &mut observer, id, PropertyKey::String(key))
            .unwrap()
    }

    fn get(&self, id: ObjectId, key: &str) -> Value {
        let descriptor = self.descriptor(id, key).unwrap();
        assert_eq!(descriptor.enumerable, key != "lastIndex");
        assert_eq!(descriptor.configurable, key != "lastIndex");
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            panic!("expected writable data property")
        };
        value
    }

    fn object(&self, id: ObjectId, key: &str) -> ObjectId {
        let Value::Object(object) = self.get(id, key) else {
            panic!("expected object")
        };
        object
    }

    fn text(&self, id: ObjectId, key: &str) -> &[u16] {
        let Value::String(text) = self.get(id, key) else {
            panic!("expected string")
        };
        self.heap.string(text).unwrap()
    }

    fn array(&self, id: ObjectId, length: u32) {
        assert_eq!(
            self.heap.kind(id).unwrap(),
            ObjectKind::Array {
                length,
                writable: true
            }
        );
        let proto = self.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        assert_eq!(self.heap.prototype(id).unwrap(), Some(proto));
    }
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Array fields are own data properties. An unmatched group is present with
/// the value undefined, and indices are absent without d.
#[test]
fn ordinary_match() {
    let mut f = Fixture::new(&units("ab"), &Policy::default());
    let id = f.matched("(z)?b", "").unwrap();
    f.array(id, 2);
    assert_eq!(f.text(id, "0"), units("b"));
    assert_eq!(f.get(id, "1"), Value::Undefined);
    assert_eq!(f.get(id, "input"), Value::String(f.input));
    assert_eq!(f.get(id, "index"), Value::Number(1.0));
    assert_eq!(f.get(id, "groups"), Value::Undefined);
    assert!(f.descriptor(id, "indices").is_none());
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
}

/// Each numbered range is a fresh array. Named indices alias the right pair,
/// and both groups objects have null prototypes even for "__proto__".
#[test]
fn indices_and_names() {
    let mut f = Fixture::new(&units("😀x"), &Policy::permissive());
    let id = f.matched("(?<__proto__>(.))(?<miss>q)?", "dgu").unwrap();
    f.array(id, 4);
    let groups = f.object(id, "groups");
    assert_eq!(f.heap.prototype(groups).unwrap(), None);
    assert_eq!(f.text(groups, "__proto__"), units("😀"));
    assert_eq!(f.get(groups, "miss"), Value::Undefined);
    let indices = f.object(id, "indices");
    f.array(indices, 4);
    let names = f.object(indices, "groups");
    assert_ne!(groups, names);
    assert_eq!(f.heap.prototype(names).unwrap(), None);
    let pair = f.object(indices, "1");
    f.array(pair, 2);
    assert_eq!(pair, f.object(names, "__proto__"));
    assert_ne!(pair, f.object(indices, "0"));
    assert_ne!(pair, f.object(indices, "2"));
    assert_eq!(f.get(pair, "0"), Value::Number(0.0));
    assert_eq!(f.get(pair, "1"), Value::Number(2.0));
    assert_eq!(f.get(indices, "3"), Value::Undefined);
    assert_eq!(f.get(names, "miss"), Value::Undefined);
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(2.0));
}

/// The participating alternative wins regardless of which duplicate came first.
#[test]
fn duplicate_names() {
    for (text, index) in [("a", "1"), ("b", "2")] {
        let mut f = Fixture::new(&units(text), &Policy::default());
        let id = f.matched(r"(?<n>a)|(?<\u006E>b)", "d").unwrap();
        let groups = f.object(id, "groups");
        let indices = f.object(id, "indices");
        let names = f.object(indices, "groups");
        assert_eq!(f.text(groups, "n"), units(text));
        assert_eq!(f.get(names, "n"), f.get(indices, index));
    }
}

/// Names are decoded to UTF-16. Substrings preserve lone surrogates, and
/// lookbehind can capture text outside the whole match.
#[test]
fn capture_extents() {
    let mut f = Fixture::new(&[0xd800, 97], &Policy::default());
    let id = f.matched(r"(?<=(?<\u{10400}>.))a", "du").unwrap();
    assert_eq!(f.get(id, "index"), Value::Number(1.0));
    assert_eq!(f.text(f.object(id, "groups"), "𐐀"), &[0xd800]);
    assert_eq!(f.text(id, "0"), &[97]);
    let indices = f.object(id, "indices");
    let pair = f.object(indices, "1");
    assert_eq!(f.get(pair, "0"), Value::Number(0.0));
    assert_eq!(f.get(pair, "1"), Value::Number(1.0));
}

/// Exhaustion at every fuel boundary, including the final property update,
/// leaves the original `lastIndex` and no published result or strings.
#[test]
fn atomic_exhaustion() {
    let input = units("za");
    let mut f = Fixture::new(&input, &Policy::default());
    let initial = f.budget.used(Resource::Fuel);
    let memory = f.budget.used(Resource::MemoryBytes);
    let _result = f.matched("(?<name>a)", "dg").unwrap();
    let required = f.budget.used(Resource::Fuel);
    for (resource, limit) in (initial..required)
        .map(|n| (Resource::Fuel, n))
        .chain([(Resource::MemoryBytes, memory)])
    {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let mut f = Fixture::new(&input, &policy);
        assert!(matches!(f.matched("(?<name>a)","dg"),Err(Fault::Exhausted(r)) if r==resource));
        assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
        let mut observer = Budget::new(&Policy::default());
        assert!(
            f.heap
                .find(&Local, &mut observer, &units("index"))
                .unwrap()
                .is_none()
        );
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(required));
    let mut f = Fixture::new(&input, &policy);
    f.matched("(?<name>a)", "dg").unwrap();
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(2.0));
}

/// Dropping the scratch or abandoning a prepared result must not publish any
/// staged data. A terminal cancellation observed during cleanup wins.
#[test]
fn cancellation_before_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        for abandon in [false, true] {
            let mut f = Fixture::new(&units("za"), &policy);
            let pending = {
                let mut slots = vec![Slot::default(); capacity(1).unwrap()];
                let step = || Ok::<(), Infallible>(());
                let pattern = parse(
                    &units("a"),
                    Flags::parse(&units("dg")).unwrap(),
                    &mut slots,
                    step,
                )
                .unwrap();
                let last = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
                let mut stack = MatchStack::new(&Local, &mut f.budget).unwrap();
                let found = ready(Found::search(
                    &Local,
                    &mut stack,
                    &mut f.heap,
                    Value::String(f.input),
                    pattern,
                    0,
                ))
                .unwrap()
                .expect("expected successful match");
                ready(found.prepare(&Local, last)).unwrap()
            };
            if abandon {
                drop(pending);
            } else {
                assert!(matches!(f.budget.check(&Cancelled), Err(Fault::Cancelled)));
                assert!(matches!(
                    pending.commit(&Local, &mut f.budget),
                    Err(Fault::Cancelled)
                ));
            }
            assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
            let mut observer = Budget::new(&policy);
            assert!(
                f.heap
                    .find(&Local, &mut observer, &units("indices"))
                    .unwrap()
                    .is_none()
            );
        }
    }
}

/// Two-pass lists preserve absent captures, empty and whole ranges, and
/// reject out-of-bounds capture data before publication.
#[test]
fn substring_lists() {
    let mut f = Fixture::new(&[0xd800, 0xdc00], &Policy::default());
    let mut size = List::primitive(&mut f.heap, Value::String(f.input))
        .unwrap()
        .unwrap();
    let ranges = [Some(0..2), None, Some(0..1), Some(1..1), Some(1..2)];
    assert!(matches!(
        ready(
            size.count(&mut f.heap)
                .unwrap()
                .push(&Local, &mut f.budget, Some(0..3))
        ),
        Err(Fault::InvalidState)
    ));
    for range in ranges.iter().cloned() {
        ready(
            size.count(&mut f.heap)
                .unwrap()
                .push(&Local, &mut f.budget, range),
        )
        .unwrap();
    }
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let mut writer = size.write(&Local, &mut f.budget, &mut f.heap).unwrap();
    for range in ranges {
        ready(writer.pass().push(&Local, &mut f.budget, range)).unwrap();
    }
    assert_eq!(writer.pass().length(), size.length());
    assert!(matches!(
        ready(writer.pass().push(&Local, &mut f.budget, None)),
        Err(Fault::InvalidState)
    ));
    let (batch, id) = writer.finish().unwrap();
    batch.commit();
    f.array(id, 5);
    assert_eq!(f.get(id, "0"), Value::String(f.input));
    assert_eq!(f.get(id, "1"), Value::Undefined);
    assert_eq!(f.text(id, "2"), &[0xd800]);
    assert!(f.text(id, "3").is_empty());
    assert_eq!(f.text(id, "4"), &[0xdc00]);
}

/// Replacers receive captures before the UTF-16 offset and input. Named
/// groups share capture values and do not expose an indices array.
#[test]
fn replacement_arguments() {
    for (text, named) in [("(?:(?<x>a)|(?<x>b))()", true), ("(?:(a)|(b))()", false)] {
        let mut f = Fixture::new(&units("🐛b"), &Policy::default());
        let mut slots = vec![Slot::default(); capacity(text.len()).unwrap()];
        let step = || Ok::<(), Infallible>(());
        let pattern = parse(
            &units(text),
            Flags::parse(&units("du")).unwrap(),
            &mut slots,
            step,
        )
        .unwrap();
        let count = if named { 7 } else { 6 };
        for capacity in [count - 1, count + 1] {
            let start = f.heap.slot_count().unwrap();
            let mut stack = MatchStack::new(&Local, &mut f.budget).unwrap();
            let found = ready(Found::search(
                &Local,
                &mut stack,
                &mut f.heap,
                Value::String(f.input),
                pattern,
                0,
            ))
            .unwrap()
            .expect("expected successful match");
            let caps = ready(found.measure(&Local)).unwrap();
            assert_eq!(caps.argument_count(), Some(count));
            let mut registers = vec![Value::Null; capacity];
            let written = ready(caps.arguments(&Local, &mut registers));
            drop(stack);
            if capacity < count {
                assert!(matches!(written, Err(Fault::Capacity)));
                drop(written);
                assert_eq!(f.heap.slot_count().unwrap(), start);
                assert!(registers.iter().all(|&v| v == Value::Null));
                continue;
            }
            let (batch, written) = written.unwrap();
            assert_eq!(written, count);
            batch.commit();
            let Value::String(b) = registers[0] else {
                panic!()
            };
            assert_eq!(f.heap.string(b).unwrap(), units("b"));
            assert_eq!(registers[1], Value::Undefined);
            assert_eq!(registers[2], Value::String(b));
            let Value::String(empty) = registers[3] else {
                panic!()
            };
            assert!(f.heap.string(empty).unwrap().is_empty());
            assert_eq!(registers[4], Value::Number(2.0));
            assert_eq!(registers[5], Value::String(f.input));
            if named {
                let Value::Object(groups) = registers[6] else {
                    panic!()
                };
                assert_eq!(f.heap.prototype(groups).unwrap(), None);
                assert_eq!(f.get(groups, "x"), Value::String(b));
            }
            assert_eq!(registers[count], Value::Null);
            let mut objects = 0;
            for i in start..f.heap.slot_count().unwrap() {
                if let Some(kind) = f.heap.object_at(i).unwrap() {
                    assert_eq!(kind, ObjectKind::Ordinary);
                    objects += 1;
                }
            }
            assert_eq!(objects, usize::from(named));
        }
    }
}

/// Splitting by a guest matcher preserves object identity, negative zero
/// and explicit undefined among the surrounding subject slices.
#[test]
fn guest_captures() {
    use jillclimb_regexp_result::Element;

    let mut f = Fixture::new(&units("abc"), &Policy::default());
    let items = [
        Element::Substring { start: 0, end: 1 },
        Element::Capture(Value::Object(f.receiver)),
        Element::Capture(Value::Number(-0.0)),
        Element::Capture(Value::Undefined),
        Element::Substring { start: 2, end: 3 },
    ];
    let mut size = List::primitive(&mut f.heap, Value::String(f.input))
        .unwrap()
        .unwrap();
    for item in items {
        ready(
            size.count(&mut f.heap)
                .unwrap()
                .append(&Local, &mut f.budget, item),
        )
        .unwrap();
    }
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let mut writer = size.write(&Local, &mut f.budget, &mut f.heap).unwrap();
    for item in items {
        ready(writer.pass().append(&Local, &mut f.budget, item)).unwrap();
    }
    assert_eq!(writer.pass().length(), size.length());
    let (batch, id) = writer.finish().unwrap();
    batch.commit();
    f.array(id, 5);
    assert_eq!(f.text(id, "0"), units("a"));
    assert_eq!(f.get(id, "1"), Value::Object(f.receiver));
    assert!(f.get(id, "2").same_value(Value::Number(-0.0)));
    assert_eq!(f.get(id, "3"), Value::Undefined);
    assert_eq!(f.text(id, "4"), units("c"));
}

/// A primitive input spelling is part of the transaction. Dropping a
/// staged match or callback cannot retain it or update `lastIndex`.
#[test]
fn primitive_publication() {
    let text = units("(?<all>.+)");
    let mut slots = vec![Slot::default(); capacity(text.len()).unwrap()];
    let step = || Ok::<(), Infallible>(());
    let pattern = parse(&text, Flags::parse(&units("dg")).unwrap(), &mut slots, step).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::new(&[], &policy);
        let value = Value::Number(-1024.125);
        let subject = units("-1024.125");
        let count = f.heap.slot_count().unwrap();
        for commit in [false, true] {
            let last = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
            let mut stack = MatchStack::new(&Local, &mut f.budget).unwrap();
            let found = ready(Found::search(
                &Local,
                &mut stack,
                &mut f.heap,
                value,
                pattern,
                0,
            ))
            .unwrap()
            .expect("expected successful match");
            let pending = ready(found.prepare(&Local, last)).unwrap();
            drop(stack);
            if commit {
                let result = pending.commit(&Local, &mut f.budget).unwrap();
                assert_eq!(f.text(result, "input"), subject);
                assert_eq!(f.get(result, "0"), f.get(result, "input"));
                assert_eq!(f.get(result, "1"), f.get(result, "input"));
                assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(9.0));
            } else {
                drop(pending);
                assert_eq!(f.heap.slot_count().unwrap(), count);
                assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
            }
        }
        let subject = units("true");
        let count = f.heap.slot_count().unwrap();
        let mut stack = MatchStack::new(&Local, &mut f.budget).unwrap();
        let found = ready(Found::search(
            &Local,
            &mut stack,
            &mut f.heap,
            Value::Boolean(true),
            pattern,
            0,
        ))
        .unwrap()
        .expect("expected successful match");
        let captures = ready(found.measure(&Local)).unwrap();
        let mut regs = [Value::Undefined; 5];
        let (batch, n) = ready(captures.arguments(&Local, &mut regs)).unwrap();
        drop(stack);
        assert_eq!(n, 5);
        let Value::String(id) = regs[3] else { panic!() };
        assert_eq!(batch.string(id).unwrap(), subject);
        assert_eq!(regs[0], Value::String(id));
        assert_eq!(regs[1], Value::String(id));
        drop(batch);
        assert_eq!(f.heap.slot_count().unwrap(), count);
        assert!(
            f.heap
                .find(&Local, &mut f.budget, &subject)
                .unwrap()
                .is_none()
        );
    }
}

/// Searching a prefix publishes only the matched text but retains the
/// original subject as the input of both the match and its captures.
#[test]
fn publish_from_searched_input() {
    let mut f = Fixture::new(&units("ab"), &Policy::default());
    let before = f.heap.regexp_history().unwrap();
    let result = f.matched("(a)", "").unwrap();
    assert_ne!(f.heap.regexp_history().unwrap(), before);
    assert_eq!(f.text(result, "0"), units("a"));
    assert_eq!(f.text(result, "1"), units("a"));
    assert_eq!(f.get(result, "input"), Value::String(f.input));
}

/// A peer descriptor can point at the same numbered matcher and a key
/// naming something else. Neither a bad key nor a read-only observation
/// may publish a match, an index, or legacy history.
#[test]
fn last_index_only() {
    let policy = Policy::default();
    let mut f = Fixture::with_names(&units("ab"), &policy, &["else", "lastIndex"]);
    let mut peer = Fixture::with_names(&units("ab"), &policy, &["lastIndex", "else"]);
    let wrong = MatchIndex::get(&Local, &mut peer.budget, &mut peer.heap, peer.receiver).unwrap();
    assert_eq!(peer.receiver, f.receiver);
    let PropertyKey::String(name) = wrong.index().key() else {
        panic!()
    };
    assert_eq!(f.heap.string(name).unwrap(), units("else"));
    let last = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
    let before = f.heap.regexp_history().unwrap();
    let mut slots = vec![Slot::default(); capacity(1).unwrap()];
    let pattern = parse(
        &units("a"),
        Flags::parse(&units("g")).unwrap(),
        &mut slots,
        || Ok::<(), Infallible>(()),
    )
    .unwrap();
    let mut stack = MatchStack::new(&Local, &mut f.budget).unwrap();
    let found = ready(Found::search(
        &Local,
        &mut stack,
        &mut f.heap,
        Value::String(f.input),
        pattern,
        0,
    ))
    .unwrap()
    .unwrap();
    assert!(matches!(
        ready(found.prepare(&Local, wrong)),
        Err(Fault::InvalidState)
    ));
    drop(stack);
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
    let descriptor = Descriptor {
        enumerable: false,
        configurable: false,
        kind: Kind::Data {
            value: Value::Number(0.0),
            writable: false,
        },
    };
    assert!(
        f.heap
            .define(
                &Local,
                &mut f.budget,
                f.receiver,
                last.index().key(),
                descriptor.into()
            )
            .unwrap()
    );
    let count = f.heap.slot_count().unwrap();
    assert!(matches!(f.matched("a", "g"), Err(Fault::InvalidState)));
    let current = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
    assert!(!current.index().writable());
    assert_eq!(current.index().value, Value::Number(0.0));
    assert_eq!(f.heap.slot_count().unwrap(), count);
    assert_eq!(f.heap.regexp_history().unwrap(), before);
}

/// A short write cannot release its batch or expose a partially filled array.
#[test]
fn incomplete_list_can_retry() {
    let mut f = Fixture::new(&[42], &Policy::default());
    let mut size = List::primitive(&mut f.heap, Value::String(f.input))
        .unwrap()
        .unwrap();
    ready(
        size.count(&mut f.heap)
            .unwrap()
            .push(&Local, &mut f.budget, Some(0..1)),
    )
    .unwrap();
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let slots = f.heap.slot_count().unwrap();
    let writer = size.write(&Local, &mut f.budget, &mut f.heap).unwrap();
    assert!(matches!(writer.finish(), Err(Fault::InvalidState)));
    assert_eq!(f.heap.slot_count().unwrap(), slots);

    let mut writer = size.write(&Local, &mut f.budget, &mut f.heap).unwrap();
    let mut peer = Budget::new(&Policy::default());
    assert!(matches!(
        ready(writer.pass().push(&Local, &mut peer, None)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), 0);
    ready(writer.pass().push(&Local, &mut f.budget, Some(0..1))).unwrap();
    let (batch, id) = writer.finish().unwrap();
    batch.commit();
    f.array(id, 1);
    assert_eq!(f.get(id, "0"), Value::String(f.input));
}

#[test]
fn peer_index() {
    let policy = Policy::default();
    let mut f = Fixture::with_names(&units("ab"), &policy, &[]);
    let mut peer = Fixture::with_names(&units("ab"), &policy, &[]);
    let wrong = MatchIndex::get(&Local, &mut peer.budget, &mut peer.heap, peer.receiver).unwrap();
    let last = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
    assert_eq!(peer.receiver, f.receiver);
    assert_eq!(wrong.index().key(), last.index().key());
    let before = f.heap.regexp_history().unwrap();
    let count = f.heap.slot_count().unwrap();
    assert!(matches!(
        f.match_index("a", "g", wrong),
        Err(Fault::InvalidState)
    ));
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
    assert_eq!(f.heap.regexp_history().unwrap(), before);
    assert_eq!(f.heap.slot_count().unwrap(), count);
    f.match_index("a", "g", last).unwrap();
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(1.0));
}

#[test]
fn collected_index() {
    let mut f = Fixture::with_names(&units("ab"), &Policy::default(), &[]);
    let saved = MatchIndex::get(&Local, &mut f.budget, &mut f.heap, f.receiver).unwrap();
    let count = f.heap.slot_count().unwrap() as usize;
    let mut slots = vec![GcSlot::default(); count];
    let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    gc.object(f.receiver).unwrap();
    gc.string(f.input).unwrap();
    let trace = f.heap.gc_roots(&mut gc).unwrap();
    while let Some((_, id)) = gc.pop().unwrap() {
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut f.budget).unwrap();
    f.receiver = gc.object(f.receiver).unwrap();
    f.input = gc.string(f.input).unwrap();
    assert!(matches!(
        f.match_index("a", "g", saved),
        Err(Fault::InvalidState)
    ));
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(0.0));
    f.matched("a", "g").unwrap();
    assert_eq!(f.get(f.receiver, "lastIndex"), Value::Number(1.0));
}

/// A long capture must slice the heap that measured it, even for equal IDs.
#[test]
fn measured_subject() {
    let mut f = Fixture::new(&[97; 12], &Policy::default());
    let mut g = Fixture::new(&[98; 12], &Policy::default());
    assert_eq!(f.input, g.input);
    let mut size = List::primitive(&mut f.heap, Value::String(f.input))
        .unwrap()
        .unwrap();
    ready(
        size.count(&mut f.heap)
            .unwrap()
            .push(&Local, &mut f.budget, Some(1..11)),
    )
    .unwrap();
    let used = g.budget.used(Resource::Fuel);
    assert!(matches!(size.subject(&g.heap), Err(Fault::InvalidState)));
    assert!(matches!(size.count(&mut g.heap), Err(Fault::InvalidState)));
    assert!(matches!(
        ready(size.reserve(&Local, &mut g.budget, &mut g.heap)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        size.write(&Local, &mut g.budget, &mut g.heap),
        Err(Fault::InvalidState)
    ));
    assert_eq!(g.budget.used(Resource::Fuel), used);
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let mut writer = size.write(&Local, &mut f.budget, &mut f.heap).unwrap();
    ready(writer.pass().push(&Local, &mut f.budget, Some(1..11))).unwrap();
    let (batch, id) = writer.finish().unwrap();
    batch.commit();
    assert_eq!(f.text(id, "0"), &[97; 10]);
}
