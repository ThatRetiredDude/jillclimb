#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;

use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp::{Flags, Slot, capacity, parse};
use jillclimb_regexp_match::{Frame, Matcher, Outcome};
use jillclimb_regexp_result::{List, prepare};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Cancelled;

impl jillclimb_policy::Host for Cancelled {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        true
    }
}

struct Fixture {
    heap: Heap<Local>,
    budget: Budget,
    input: StringId,
    receiver: ObjectId,
    last_index: PropertyKey,
}

impl Fixture {
    fn new(text: &[u16], policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let nroots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, nroots + 5, text.len() + 9)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let prototype = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, prototype)
            .unwrap();
        let receiver = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let last_index =
            PropertyKey::String(heap.intern_str(&Local, &mut budget, "lastIndex").unwrap());
        let mut descriptor = Descriptor::data(Value::Number(0.0));
        descriptor.enumerable = false;
        descriptor.configurable = false;
        assert!(
            heap.define(&Local, &mut budget, receiver, last_index, descriptor.into())
                .unwrap()
        );
        let input = heap.intern(&Local, &mut budget, text).unwrap();
        Self {
            heap,
            budget,
            input,
            receiver,
            last_index,
        }
    }

    fn matched(&mut self, source: &str, flags: &str) -> Result<ObjectId, Fault<TryReserveError>> {
        let text = units(source);
        let flags = Flags::parse(&units(flags)).unwrap();
        let mut slots = vec![Slot::default(); capacity(text.len()).unwrap()];
        let step = || Ok::<(), Infallible>(());
        let pattern = parse(&text, flags, &mut slots, step).unwrap();
        let mut matcher = Matcher::new(pattern, self.heap.string(self.input).unwrap(), 0);
        let mut frames = vec![Frame::default(); 128];
        let Outcome::Matched(found) = matcher.run(&mut frames, step).unwrap() else {
            panic!("expected successful match")
        };
        let update = (flags.sticky() || flags.global()).then_some((self.receiver, self.last_index));
        let pending = ready(prepare(
            &Local,
            &mut self.budget,
            &mut self.heap,
            self.input,
            pattern,
            found,
            update,
        ))?;
        drop((slots, frames));
        pending.commit(&Local, &mut self.budget, None)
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
                let mut matcher = Matcher::new(pattern, f.heap.string(f.input).unwrap(), 0);
                let mut frames = [];
                let Outcome::Matched(found) = matcher.run(&mut frames, step).unwrap() else {
                    panic!()
                };
                ready(prepare(
                    &Local,
                    &mut f.budget,
                    &mut f.heap,
                    f.input,
                    pattern,
                    found,
                    Some((f.receiver, f.last_index)),
                ))
                .unwrap()
            };
            if abandon {
                drop(pending);
            } else {
                assert!(matches!(f.budget.check(&Cancelled), Err(Fault::Cancelled)));
                assert!(matches!(
                    pending.commit(&Local, &mut f.budget, None),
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
    let mut size = List::measure(f.input);
    let ranges = [Some(0..2), None, Some(0..1), Some(1..1), Some(1..2)];
    assert!(matches!(
        size.push(&Local, &mut f.budget, &mut f.heap, Some(0..3)),
        Err(Fault::InvalidState)
    ));
    for range in ranges.iter().cloned() {
        size.push(&Local, &mut f.budget, &mut f.heap, range)
            .unwrap();
    }
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let mut batch = f.heap.batch();
    let (mut writer, id) = size.write(&Local, &mut f.budget, &mut batch).unwrap();
    for range in ranges {
        writer
            .push(&Local, &mut f.budget, &mut batch, range)
            .unwrap();
    }
    assert_eq!(writer.length(), size.length());
    assert!(matches!(
        writer.push(&Local, &mut f.budget, &mut batch, None),
        Err(Fault::InvalidState)
    ));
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
        let mut frames = vec![Frame::default(); 64];
        let count = if named { 7 } else { 6 };
        for capacity in [count - 1, count + 1] {
            let mut matcher = Matcher::new(pattern, f.heap.string(f.input).unwrap(), 0);
            let Outcome::Matched(found) = matcher.run(&mut frames, step).unwrap() else {
                panic!()
            };
            let caps = jillclimb_regexp_result::Captures::measure(
                &Local,
                &mut f.budget,
                &f.heap,
                f.input,
                pattern,
                found,
            )
            .unwrap();
            assert_eq!(caps.argument_count(), Some(count));
            ready(
                f.heap
                    .reserve(&Local, &mut f.budget, caps.slots(), caps.units()),
            )
            .unwrap();
            let mut registers = vec![Value::Null; capacity];
            let start = f.heap.slot_count().unwrap();
            let mut batch = f.heap.batch();
            let written = caps.arguments(&Local, &mut f.budget, &mut batch, &mut registers);
            if capacity < count {
                assert!(matches!(written, Err(Fault::Capacity)));
                assert_eq!(batch.slot_count().unwrap(), start);
                assert!(registers.iter().all(|&v| v == Value::Null));
                continue;
            }
            assert_eq!(written.unwrap(), count);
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
    let mut size = List::measure(f.input);
    for item in items {
        size.append(&Local, &mut f.budget, &mut f.heap, item)
            .unwrap();
    }
    ready(size.reserve(&Local, &mut f.budget, &mut f.heap)).unwrap();
    let mut batch = f.heap.batch();
    let (mut writer, id) = size.write(&Local, &mut f.budget, &mut batch).unwrap();
    for item in items {
        writer
            .append(&Local, &mut f.budget, &mut batch, item)
            .unwrap();
    }
    assert_eq!(writer.length(), size.length());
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
    use jillclimb_regexp_result::{Captures, prepare_primitive};
    let text = units("(?<all>.+)");
    let mut slots = vec![Slot::default(); capacity(text.len()).unwrap()];
    let step = || Ok::<(), Infallible>(());
    let pattern = parse(&text, Flags::parse(&units("dg")).unwrap(), &mut slots, step).unwrap();
    let mut frames = vec![Frame::default(); 96];
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::new(&[], &policy);
        let value = Value::Number(-1024.125);
        let subject = units("-1024.125");
        let count = f.heap.slot_count().unwrap();
        for commit in [false, true] {
            let Outcome::Matched(found) = Matcher::new(pattern, &subject, 0)
                .run(&mut frames, step)
                .unwrap()
            else {
                panic!()
            };
            let pending = ready(prepare_primitive(
                &Local,
                &mut f.budget,
                &mut f.heap,
                value,
                pattern,
                found,
                Some((f.receiver, f.last_index)),
            ))
            .unwrap();
            if commit {
                let result = pending.commit(&Local, &mut f.budget, None).unwrap();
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
        let Outcome::Matched(found) = Matcher::new(pattern, &subject, 0)
            .run(&mut frames, step)
            .unwrap()
        else {
            panic!()
        };
        let cap = Captures::primitive(
            &Local,
            &mut f.budget,
            &f.heap,
            Value::Boolean(true),
            pattern,
            found,
        )
        .unwrap();
        ready(
            f.heap
                .reserve(&Local, &mut f.budget, cap.slots(), cap.units()),
        )
        .unwrap();
        let mut batch = f.heap.batch();
        let mut regs = [Value::Undefined; 5];
        assert_eq!(
            cap.arguments(&Local, &mut f.budget, &mut batch, &mut regs)
                .unwrap(),
            5
        );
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
