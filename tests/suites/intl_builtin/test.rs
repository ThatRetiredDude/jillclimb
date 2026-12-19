//! Direct built-in calls on an isolated, fallible guest heap.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::Relaxed};

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{IntlMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);

#[derive(Default)]
struct Storage {
    refuse: AtomicBool,
    cancel: AtomicBool,
    cancel_after: AtomicUsize,
}

impl Host for Storage {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
            || self
                .cancel_after
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                == Ok(1)
    }
}

impl HeapHost for Storage {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> io::Result<Self::HeapSlots> {
        Local.heap_slots(count).await.map_err(io::Error::other)
    }

    async fn string_units(&self, count: usize) -> io::Result<Self::StringUnits> {
        if self.refuse.load(Relaxed) {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        Local.string_units(count).await.map_err(io::Error::other)
    }
}

struct Fixture {
    host: Storage,
    budget: OwnedBudget,
    heap: OwnedHeap<Storage>,
}

impl Fixture {
    fn new(policy: &Policy) -> Self {
        let host = Storage::default();
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let roots = [
            Intrinsic::ObjectPrototype,
            Intrinsic::ArrayPrototype,
            Intrinsic::BooleanPrototype,
            Intrinsic::Segmenter,
            Intrinsic::SegmenterPrototype,
            Intrinsic::SegmentsPrototype,
            Intrinsic::SegmentIteratorPrototype,
        ];
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + roots.len();
        ready(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        for root in roots {
            let id = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            heap.install_intrinsic(root, id).unwrap();
        }
        Self { host, budget, heap }
    }

    fn units(&mut self, units: &[u16]) -> Value {
        ready(
            self.heap
                .reserve(&self.host, &mut self.budget, 1, units.len()),
        )
        .unwrap();
        Value::String(
            self.heap
                .intern(&self.host, &mut self.budget, units)
                .unwrap(),
        )
    }

    fn text(&mut self, text: &str) -> Value {
        self.units(&text.encode_utf16().collect::<Vec<_>>())
    }

    fn object(&mut self, fields: &[(&str, Value)]) -> Value {
        let units = fields.iter().map(|(key, _)| key.len()).sum();
        ready(
            self.heap
                .reserve(&self.host, &mut self.budget, 1 + fields.len() * 2, units),
        )
        .unwrap();
        let id = self
            .heap
            .create_object(&self.host, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        for &(name, value) in fields {
            let key = self
                .heap
                .intern_str(&self.host, &mut self.budget, name)
                .unwrap();
            assert!(
                self.heap
                    .define(
                        &self.host,
                        &mut self.budget,
                        id,
                        PropertyKey::String(key),
                        Descriptor::data(value).into()
                    )
                    .unwrap()
            );
        }
        Value::Object(id)
    }

    fn get(&mut self, object: Value, name: &'static str) -> Value {
        jillclimb_locale_list::get_option(
            &self.host,
            &mut self.budget,
            &self.heap,
            id(object),
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn inspect(
        &mut self,
        request: Option<StringId>,
        inspect: impl FnOnce(&Storage, &[u16]) -> Result<(), Fault<io::Error>>,
    ) -> Result<Option<()>, Fault<io::Error>> {
        ready(jillclimb_locale_list::with_selected(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            request,
            |_, tag| inspect(&self.host, tag),
        ))
    }

    fn construct(&mut self, args: &[Value]) -> BuiltinStep {
        self.try_construct(args).unwrap()
    }

    fn try_construct(&mut self, args: &[Value]) -> Result<BuiltinStep, Fault<io::Error>> {
        let target = self.heap.intrinsic(Intrinsic::Segmenter).unwrap();
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args,
        };
        ready(jillclimb_intl_builtin::call(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            IntlMethod::Segmenter,
            call,
        ))
    }

    fn method(
        &mut self,
        method: IntlMethod,
        receiver: Value,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<io::Error>> {
        let call = Call {
            receiver,
            new_target: None,
            args,
        };
        ready(jillclimb_intl_builtin::call(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
    }

    fn invoke(&mut self, method: IntlMethod, receiver: Value, args: &[Value]) -> Value {
        result(self.method(method, receiver, args).unwrap())
    }

    fn normalize(&mut self, receiver: Value, form: Value) -> Result<BuiltinStep, Fault<io::Error>> {
        let call = Call {
            receiver,
            new_target: None,
            args: &[form],
        };
        ready(jillclimb_intl_builtin::normalize(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            call,
        ))
    }
}

fn result(step: BuiltinStep) -> Value {
    let BuiltinStep::Return(value) = step else {
        panic!("{step:?}")
    };
    value
}

fn id(value: Value) -> ObjectId {
    let Value::Object(id) = value else {
        panic!("{value:?}")
    };
    id
}

/// An invalid form completes before string allocation. Neither normalization
/// entry point may interpret that form or charge fuel to another heap's payer.
#[test]
fn normalize_requires_the_heap_payer() {
    let policy = Policy::default();
    let mut js = Fixture::new(&policy);
    let mut other = Fixture::new(&policy);
    let input = js.units(&[0x41, 0x30a]);
    let fuel = other.budget.used(Resource::Fuel);
    let call = Call {
        receiver: input,
        args: &[input],
        new_target: None,
    };
    let step = ready(jillclimb_intl_builtin::normalize(
        &js.host,
        &mut other.budget,
        &mut js.heap,
        call,
    ));
    assert!(matches!(step, Err(Fault::InvalidState)));
    let text = jillclimb_coerce::Text::converted::<io::Error>(input).unwrap();
    let step = ready(jillclimb_intl_builtin::normalize_text(
        &js.host,
        &mut other.budget,
        &mut js.heap,
        text,
        Some(input),
    ));
    assert!(matches!(step, Err(Fault::InvalidState)));
    assert_eq!(other.budget.used(Resource::Fuel), fuel);
    assert_eq!(js.normalize(input, input).unwrap(), RANGE_ERROR);
    let composed = result(js.normalize(input, Value::Undefined).unwrap());
    assert_eq!(composed, js.units(&[0xc5]));
}

/// NFC is the default. Lone surrogates survive normalization, and
/// nullish receivers and invalid forms have distinct guest errors.
#[test]
fn normalize() {
    let mut js = Fixture::new(&Policy::default());
    let input = js.units(&[0xd800, 0x41, 0x30a, 0xdc00]);
    let out = result(js.normalize(input, Value::Undefined).unwrap());
    assert_eq!(out, js.units(&[0xd800, 0xc5, 0xdc00]));
    let nfd = js.text("NFD");
    assert_eq!(result(js.normalize(out, nfd).unwrap()), input);
    let bad = js.text("nfC");
    assert_eq!(js.normalize(input, bad).unwrap(), RANGE_ERROR);
    assert_eq!(js.normalize(Value::Null, bad).unwrap(), TYPE_ERROR);
    ready(js.heap.reserve(&js.host, &mut js.budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(
        js.heap
            .create_symbol(&js.host, &mut js.budget, None)
            .unwrap(),
    );
    assert_eq!(js.normalize(symbol, bad).unwrap(), TYPE_ERROR);
    assert_eq!(js.normalize(input, symbol).unwrap(), TYPE_ERROR);
    let number = result(
        js.normalize(Value::Number(-1.25), Value::Undefined)
            .unwrap(),
    );
    assert_eq!(number, js.text("-1.25"));
}

/// A refusal during expansion preserves the original string, releases
/// staged storage and never replenishes work already spent.
#[test]
fn refused_normalization() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let form = js.text("NFKD");
        let input = js.units(&[0xfdfa; 64]);
        let memory = js.budget.used(Resource::MemoryBytes);
        let fuel = js.budget.used(Resource::Fuel);
        js.host.refuse.store(true, Relaxed);
        let Fault::Host(error) = js.normalize(input, form).unwrap_err() else {
            panic!("host refusal")
        };
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
        assert_eq!(memory, js.budget.used(Resource::MemoryBytes));
        assert!(js.budget.used(Resource::Fuel) > fuel);
        js.host.refuse.store(false, Relaxed);
        let Value::String(out) = result(js.normalize(input, form).unwrap()) else {
            panic!("string")
        };
        assert_eq!(js.heap.string(out).unwrap().len(), 64 * 18);
        js.host.cancel.store(true, Relaxed);
        assert!(matches!(js.normalize(input, form), Err(Fault::Cancelled)));
    }
}

/// Reject a redirected buffer before normalization writes, whether the
/// substitute shortens, lengthens or preserves the measured output size.
/// Also check the second pass when the same backing changes its contents.
/// Both failures must leave the heap intact and spent fuel charged.
#[test]
fn changed_normalization_length() {
    #[derive(Clone, Copy)]
    enum View {
        Redirect,
        InPlace,
        Saved,
    }
    struct Changing<'a>(&'a AtomicU16, View);

    impl Host for Changing<'_> {
        type Error = TryReserveError;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl<'a> HeapHost for Changing<'a> {
        type HeapSlots = Vec<HeapSlot>;
        type StringUnits = Units<'a>;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
            Local.heap_slots(count).await
        }

        async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
            assert_eq!(count, 4);
            Ok(Units {
                view: self.1,
                replacement: self.0,
                stable: [0; 4],
                changed: [0; 4],
            })
        }
    }

    struct Units<'a> {
        view: View,
        replacement: &'a AtomicU16,
        stable: [u16; 4],
        changed: [u16; 4],
    }

    impl AsRef<[u16]> for Units<'_> {
        fn as_ref(&self) -> &[u16] {
            if matches!(self.view, View::Saved) && self.replacement.load(Relaxed) != 0 {
                return &self.changed;
            }
            &self.stable
        }
    }

    impl AsMut<[u16]> for Units<'_> {
        fn as_mut(&mut self) -> &mut [u16] {
            let replacement = self.replacement.load(Relaxed);
            match self.view {
                View::Saved => {
                    self.stable[1] = self.changed[1];
                    self.view = View::InPlace;
                    &mut self.stable
                }
                View::Redirect | View::InPlace if replacement == 0 => &mut self.stable,
                View::Redirect => {
                    self.changed = self.stable;
                    self.changed[1] = replacement;
                    &mut self.changed
                }
                View::InPlace => {
                    // Save the original unit for the next writable loan.
                    self.changed = self.stable;
                    self.stable[1] = replacement;
                    self.view = View::Saved;
                    &mut self.stable
                }
            }
        }
    }

    for policy in [Policy::default(), Policy::permissive()] {
        for (view, original, changed) in [
            (View::Redirect, 0x41, 0x30a),
            (View::Redirect, 0x30a, 0x41),
            (View::Redirect, 0x41, 0x42),
            (View::InPlace, 0x41, 0x30a),
            (View::InPlace, 0x30a, 0x41),
        ] {
            let replacement = AtomicU16::new(0);
            let host = Changing(&replacement, view);
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&host, &mut budget, 2, 4)).unwrap();
            let source = [0x41, original];
            let input = heap.intern(&host, &mut budget, &source).unwrap();
            let call = Call {
                receiver: Value::String(input),
                new_target: None,
                args: &[],
            };
            let slots = heap.slot_count().unwrap();
            let memory = budget.used(Resource::MemoryBytes);
            let fuel = budget.used(Resource::Fuel);
            replacement.store(changed, Relaxed);
            let error = ready(jillclimb_intl_builtin::normalize(
                &host,
                &mut budget,
                &mut heap,
                call,
            ))
            .unwrap_err();
            if matches!(view, View::InPlace) && original == 0x30a {
                assert!(matches!(error, Fault::Capacity));
            } else {
                assert!(matches!(error, Fault::InvalidState));
            }
            assert!(budget.used(Resource::Fuel) > fuel);
            if matches!(view, View::InPlace) {
                // The old spelling from a different address cannot repair the view.
                assert!(matches!(heap.string(input), Err(Fault::InvalidState)));
                replacement.store(0, Relaxed);
                assert_eq!(heap.string(input).unwrap()[1], changed);
                // Repair the same inline cell without publishing a new string.
                assert!(matches!(
                    heap.write_string(&host, &mut budget, None, 0, |_, _, _| Err(
                        Fault::Unsupported
                    )),
                    Err(Fault::Unsupported)
                ));
            }
            assert_eq!(heap.slot_count().unwrap(), slots);
            assert_eq!(heap.string(input).unwrap(), source);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);

            replacement.store(0, Relaxed);
            let step = ready(jillclimb_intl_builtin::normalize(
                &host,
                &mut budget,
                &mut heap,
                call,
            ))
            .unwrap();
            let Value::String(output) = result(step) else {
                panic!("normalized retry")
            };
            if original == 0x30a {
                assert_eq!(heap.string(output).unwrap(), [0xc5]);
            } else {
                assert_eq!(output, input);
            }
        }
    }
}

/// Every fuel limit that interrupts decomposition, reordering or publication
/// leaves the input intact and prevents a partial string from becoming visible.
#[test]
fn metered_normalization() {
    let source = [0xd800, 0xc5, 0x327, 0xac01, 0xdc00];
    let expected = [0xd800, 0x41, 0x327, 0x30a, 0x1100, 0x1161, 0x11a8, 0xdc00];
    let prepare = |policy: &Policy| {
        let mut js = Fixture::new(policy);
        let Value::String(input) = js.units(&source) else {
            panic!("string receiver")
        };
        let form = js.text("NFD");
        (js, input, form)
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut js, input, form) = prepare(&policy);
        let start = js.budget.used(Resource::Fuel);
        let Value::String(output) = result(js.normalize(Value::String(input), form).unwrap())
        else {
            panic!("normalized string")
        };
        assert_eq!(js.heap.string(output).unwrap(), expected);
        let end = js.budget.used(Resource::Fuel);
        assert!(end > start);
        for limit in start..=end {
            policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(limit));
            let (mut js, input, form) = prepare(&policy);
            let slots = js.heap.slot_count().unwrap();
            let step = js.normalize(Value::String(input), form);
            if limit == end {
                let Value::String(output) = result(step.unwrap()) else {
                    panic!("normalized string at the exact limit")
                };
                assert_eq!(js.heap.string(output).unwrap(), expected);
                assert_eq!(js.budget.used(Resource::Fuel), limit);
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(js.heap.slot_count().unwrap(), slots);
                assert!(matches!(
                    js.budget.check(&js.host),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            }
            assert_eq!(js.heap.string(input).unwrap(), source);
        }
    }
}

/// Validate the entire locale list, including inherited values. The matcher
/// is read before granularity, and neither option accepts aliases.
#[test]
fn construction() {
    let mut js = Fixture::new(&Policy::default());
    let en = js.text("en");
    let bad = js.text("bad_tag");
    let list = js.object(&[("length", Value::Number(3.0)), ("0", en)]);
    let proto = js.object(&[("2", bad)]);
    assert!(
        js.heap
            .set_prototype(&js.host, &mut js.budget, id(list), Some(id(proto)))
            .unwrap()
    );
    assert_eq!(js.construct(&[list, Value::Null]), RANGE_ERROR);
    assert_eq!(js.construct(&[Value::Null]), TYPE_ERROR);
    assert_eq!(js.construct(&[en, Value::Null]), TYPE_ERROR);
    let options = js.object(&[("localeMatcher", Value::Boolean(false))]);
    assert_eq!(js.construct(&[en, options]), RANGE_ERROR);
    let cap = js.text("Word");
    let options = js.object(&[("granularity", cap)]);
    assert_eq!(js.construct(&[en, options]), RANGE_ERROR);
    let missing = js.text("qaa-Latn-419-u-ca-gregory");
    let s = result(js.construct(&[missing]));
    let resolved = js.invoke(IntlMethod::ResolvedOptions, s, &[]);
    assert_eq!(js.get(resolved, "locale"), en);
    assert_eq!(js.get(resolved, "granularity"), js.text("grapheme"));
    for method in [
        IntlMethod::Segmenter,
        IntlMethod::Segment,
        IntlMethod::ResolvedOptions,
        IntlMethod::Containing,
        IntlMethod::Iterator,
        IntlMethod::Next,
    ] {
        assert_eq!(js.method(method, Value::Null, &[bad]).unwrap(), TYPE_ERROR);
    }
}

/// Locale, granularity and the instance publish together. Cancellation or
/// insufficient fuel at any stage leaves the reserved heap unchanged.
#[test]
fn limited_segmenter() {
    for explicit in [false, true] {
        let prepare = |policy: &Policy| {
            let mut js = Fixture::new(policy);
            let mut options = Value::Undefined;
            if explicit {
                let word = js.text("word");
                options = js.object(&[("granularity", word)]);
            }
            ready(js.heap.reserve(&js.host, &mut js.budget, 3, 10)).unwrap();
            (js, [Value::Undefined, options])
        };
        for mut policy in [Policy::default(), Policy::permissive()] {
            let (mut js, args) = prepare(&policy);
            let slots = js.heap.slot_count().unwrap();
            let memory = js.budget.used(Resource::MemoryBytes);
            let start = js.budget.used(Resource::Fuel);
            js.host.cancel_after.store(usize::MAX, Relaxed);
            let instance = result(js.construct(&args));
            let polls = usize::MAX - js.host.cancel_after.swap(0, Relaxed);
            let end = js.budget.used(Resource::Fuel);
            let published = |js: &Fixture, value: Value| {
                let ObjectKind::Segmenter {
                    locale,
                    granularity,
                } = js.heap.kind(id(value)).unwrap()
                else {
                    panic!("expected a Segmenter")
                };
                let name = if explicit { "word" } else { "grapheme" };
                assert_eq!(js.heap.string(locale).unwrap(), b"en".map(u16::from));
                assert_eq!(
                    js.heap.string(granularity).unwrap(),
                    name.encode_utf16().collect::<Vec<_>>()
                );
                assert_eq!(js.budget.used(Resource::Fuel), end);
            };
            published(&js, instance);
            assert!(end > start && polls > 0);
            let unchanged = |js: &Fixture| {
                assert_eq!(js.heap.slot_count().unwrap(), slots);
                assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
                assert!((start..=end).contains(&js.budget.used(Resource::Fuel)));
            };
            for poll in 1..=polls {
                let (mut js, args) = prepare(&policy);
                js.host.cancel_after.store(poll, Relaxed);
                assert!(matches!(js.try_construct(&args), Err(Fault::Cancelled)));
                assert!(matches!(js.budget.check(&js.host), Err(Fault::Cancelled)));
                unchanged(&js);
            }
            for limit in start..=end {
                policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(limit));
                let (mut js, args) = prepare(&policy);
                let step = js.try_construct(&args);
                if limit == end {
                    published(&js, result(step.unwrap()));
                } else {
                    assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                    assert!(matches!(
                        js.budget.check(&js.host),
                        Err(Fault::Exhausted(Resource::Fuel))
                    ));
                    unchanged(&js);
                }
            }
        }
    }
}

/// Containment includes the low surrogate of an astral character. Separate
/// iterators and repeated containment calls produce distinct ordinary objects.
#[test]
fn grapheme_indices() {
    let mut js = Fixture::new(&Policy::default());
    let s = result(js.construct(&[]));
    let text = js.text("𐐀\u{301}x");
    let segments = js.invoke(IntlMethod::Segment, s, &[text]);
    let first = js.invoke(IntlMethod::Containing, segments, &[Value::Number(1.9)]);
    assert_eq!(js.get(first, "input"), text);
    assert_eq!(js.get(first, "segment"), js.text("𐐀\u{301}"));
    assert_eq!(js.get(first, "index"), Value::Number(0.0));
    assert_eq!(js.get(first, "isWordLike"), Value::Undefined);
    for index in [-1.0, 4.0, f64::INFINITY] {
        assert_eq!(
            js.invoke(IntlMethod::Containing, segments, &[Value::Number(index)]),
            Value::Undefined
        );
    }
    for index in [-0.5, f64::NAN] {
        let duplicate = js.invoke(IntlMethod::Containing, segments, &[Value::Number(index)]);
        assert_ne!(first, duplicate);
        assert_eq!(js.get(duplicate, "index"), Value::Number(0.0));
    }
    let a = js.invoke(IntlMethod::Iterator, segments, &[]);
    let b = js.invoke(IntlMethod::Iterator, segments, &[]);
    for (iter, index) in [(a, 0.0), (a, 3.0), (b, 0.0)] {
        let next = js.invoke(IntlMethod::Next, iter, &[]);
        assert_eq!(js.get(next, "done"), Value::Boolean(false));
        let value = js.get(next, "value");
        assert_ne!(value, first);
        assert_eq!(js.get(value, "index"), Value::Number(index));
    }
    let next = js.invoke(IntlMethod::Next, a, &[]);
    assert_eq!(js.get(next, "done"), Value::Boolean(true));
    assert_eq!(js.get(next, "value"), Value::Undefined);
    assert_ne!(js.invoke(IntlMethod::Next, a, &[]), next);
}

/// A failed iterator result allocation leaves the boundary index intact,
/// so retry produces the same word with its original input.
#[test]
fn refused_next() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let word = js.text("word");
        let options = js.object(&[("granularity", word)]);
        let s = result(js.construct(&[Value::Undefined, options]));
        let text = js.text(&format!("{}!", "a".repeat(512)));
        let segments = js.invoke(IntlMethod::Segment, s, &[text]);
        let it = js.invoke(IntlMethod::Iterator, segments, &[]);
        let memory = js.budget.used(Resource::MemoryBytes);
        js.host.refuse.store(true, Relaxed);
        assert!(matches!(
            js.method(IntlMethod::Next, it, &[]),
            Err(Fault::Host(_))
        ));
        assert_eq!(memory, js.budget.used(Resource::MemoryBytes));
        js.host.refuse.store(false, Relaxed);
        for (index, word) in [(0.0, true), (512.0, false)] {
            let next = js.invoke(IntlMethod::Next, it, &[]);
            let value = js.get(next, "value");
            assert_eq!(js.get(value, "index"), Value::Number(index));
            assert_eq!(js.get(value, "input"), text);
            assert_eq!(js.get(value, "isWordLike"), Value::Boolean(word));
        }
    }
}

fn check_iterator_limits(input: &str, next_index: usize) {
    let prepare = |policy: &Policy| {
        let mut js = Fixture::new(policy);
        let s = result(js.construct(&[]));
        let text = js.text(input);
        let segments = js.invoke(IntlMethod::Segment, s, &[text]);
        let it = js.invoke(IntlMethod::Iterator, segments, &[]);
        (js, it)
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut js, it) = prepare(&policy);
        let start = js.budget.used(Resource::Fuel);
        let before = js.budget.used(Resource::MemoryBytes);
        js.host.cancel_after.store(usize::MAX, Relaxed);
        let first = js.invoke(IntlMethod::Next, it, &[]);
        let polls = usize::MAX - js.host.cancel_after.swap(0, Relaxed);
        let after = js.budget.used(Resource::MemoryBytes);
        let end = js.budget.used(Resource::Fuel);
        assert!(polls > 0);
        assert_eq!(js.get(first, "done"), Value::Boolean(input.is_empty()));
        assert!(end > start);
        assert!(matches!(
            js.heap.kind(id(it)).unwrap(),
            ObjectKind::SegmentIterator { index, .. } if index == next_index
        ));
        for poll in 1..=polls {
            let (mut js, it) = prepare(&policy);
            let slots = js.heap.slot_count().unwrap();
            let cursor = js.heap.kind(id(it)).unwrap();
            js.host.cancel_after.store(poll, Relaxed);
            let step = js.method(IntlMethod::Next, it, &[]);
            assert!(matches!(step, Err(Fault::Cancelled)));
            assert!(matches!(js.budget.check(&js.host), Err(Fault::Cancelled)));
            assert_eq!(js.heap.slot_count().unwrap(), slots);
            assert_eq!(js.heap.kind(id(it)).unwrap(), cursor);
            let bytes = js.budget.used(Resource::MemoryBytes);
            assert!(bytes == before || bytes == after);
            assert!((start..=end).contains(&js.budget.used(Resource::Fuel)));
        }
        for limit in start..=end {
            policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(limit));
            let (mut js, it) = prepare(&policy);
            let slots = js.heap.slot_count().unwrap();
            let step = js.method(IntlMethod::Next, it, &[]);
            if limit < end {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(js.heap.slot_count().unwrap(), slots);
                assert!(matches!(
                    js.heap.kind(id(it)).unwrap(),
                    ObjectKind::SegmentIterator { index: 0, .. }
                ));
            } else {
                assert!(matches!(
                    step.unwrap(),
                    BuiltinStep::Return(Value::Object(_))
                ));
                assert_eq!(js.budget.used(Resource::Fuel), limit);
                assert!(matches!(
                    js.heap.kind(id(it)).unwrap(),
                    ObjectKind::SegmentIterator { index, .. } if index == next_index
                ));
            }
        }
    }
}

/// Exhaustion or cancellation, including the last publication poll of
/// an empty iterator, cannot advance the cursor or expose a partial record.
#[test]
fn limited_result() {
    check_iterator_limits("ab", 1);
    check_iterator_limits("", 0);
}

/// Invalid live links and historical offsets fail before publication.
/// The original iterator still traverses combining and surrogate pairs.
#[test]
fn invalid_iterator_state() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let s = result(js.construct(&[]));
        let text = js.text("a\u{301}𐐀");
        let Value::String(input) = text else {
            panic!("string input")
        };
        let valid = js.invoke(IntlMethod::Segment, s, &[text]);
        let iterator = js.invoke(IntlMethod::Iterator, valid, &[]);
        ready(js.heap.reserve(&js.host, &mut js.budget, 6, 0)).unwrap();
        let slots = js.heap.slot_count().unwrap();
        assert!(matches!(
            js.heap
                .create_segment_iterator(&js.host, &mut js.budget, id(s), None),
            Err(Fault::InvalidState)
        ));
        for kind in [
            ObjectKind::Segmenter {
                locale: input,
                granularity: input,
            },
            ObjectKind::Segments {
                segmenter: id(valid),
                input,
            },
            ObjectKind::SegmentIterator {
                segments: id(s),
                index: 0,
            },
        ]
        .into_iter()
        .chain(
            [1, 2, 3, usize::MAX].map(|index| ObjectKind::SegmentIterator {
                segments: id(valid),
                index,
            }),
        ) {
            assert!(matches!(
                js.heap.create_object(&js.host, &mut js.budget, kind, None),
                Err(Fault::InvalidState)
            ));
            assert_eq!(js.heap.slot_count().unwrap(), slots);
        }
        for target in [s, valid, iterator] {
            assert!(matches!(
                js.heap
                    .replace_kind(&js.host, &mut js.budget, id(target), ObjectKind::Ordinary),
                Err(Fault::InvalidState)
            ));
        }
        for index in [0.0, 2.0] {
            let row = js.invoke(IntlMethod::Next, iterator, &[]);
            let part = js.get(row, "value");
            assert_eq!(js.get(part, "input"), text);
            assert_eq!(js.get(part, "index"), Value::Number(index));
        }
    }
}

/// Thousands of absent locale indices consume no guest string storage.
#[test]
fn sparse_locales() {
    let mut js = Fixture::new(&Policy::default());
    let ja = js.text("ja");
    let list = js.object(&[("length", Value::Number(4096.0)), ("4000", ja)]);
    let segmenter = result(js.construct(&[list]));
    let resolved = js.invoke(IntlMethod::ResolvedOptions, segmenter, &[]);
    assert_eq!(js.get(resolved, "locale"), ja);
    assert!(
        js.heap
            .find(&js.host, &mut js.budget, &b"3999".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Calling the async built-ins on a small native stack must not require
/// stack space proportional to the input, locale list or segment count.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut js = Fixture::new(&Policy::permissive());
            let en = js.text("en");
            let locales = js.object(&[("length", Value::Number(8.0)), ("7", en)]);
            let matched = js.invoke(IntlMethod::SupportedLocalesOf, Value::Undefined, &[locales]);
            assert_eq!(js.get(matched, "0"), en);
            let word = js.text("word");
            let opts = js.object(&[("granularity", word)]);
            let instance = result(js.construct(&[locales, opts]));
            let input = js.text(&"A\u{30a}".repeat(4096));
            let normalized = result(js.normalize(input, Value::Undefined).unwrap());
            let segments = js.invoke(IntlMethod::Segment, instance, &[normalized]);
            let iterator = js.invoke(IntlMethod::Iterator, segments, &[]);
            let record = js.invoke(IntlMethod::Next, iterator, &[]);
            let value = js.get(record, "value");
            assert_eq!(js.get(value, "segment"), normalized);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Option reads use existing data properties along the prototype chain.
/// Missing keys leave no new names in guest storage.
#[test]
fn inherited_options_without_allocation() {
    let mut js = Fixture::new(&Policy::default());
    let lookup = js.text("lookup");
    let inherited = js.object(&[("localeMatcher", lookup)]);
    let options = js.object(&[]);
    assert!(
        js.heap
            .set_prototype(&js.host, &mut js.budget, id(options), Some(id(inherited)))
            .unwrap()
    );
    js.host.refuse.store(true, Relaxed);
    let memory = js.budget.used(Resource::MemoryBytes);
    let matcher = jillclimb_locale_list::matcher(&js.host, &mut js.budget, &js.heap, id(options));
    assert_eq!(
        matcher.unwrap().unwrap(),
        jillclimb_locale_list::Matcher::Lookup
    );
    assert_eq!(
        jillclimb_locale_list::parse_matcher(&js.host, &mut js.budget, &js.heap, None).unwrap(),
        Ok(jillclimb_locale_list::Matcher::BestFit)
    );
    assert_eq!(
        jillclimb_locale_list::parse_matcher(
            &js.host,
            &mut js.budget,
            &js.heap,
            Some(Value::Undefined)
        )
        .unwrap(),
        Err(ErrorKind::Range)
    );
    let name = b"minimumSignificantDigits".map(u16::from);
    let missing =
        jillclimb_locale_list::get_option(&js.host, &mut js.budget, &js.heap, id(options), &name);
    assert_eq!(missing.unwrap(), Value::Undefined);
    assert!(
        js.heap
            .find(&js.host, &mut js.budget, &name)
            .unwrap()
            .is_none()
    );
    assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
    js.host.cancel.store(true, Relaxed);
    assert!(matches!(
        jillclimb_locale_list::matcher(&js.host, &mut js.budget, &js.heap, id(options)),
        Err(Fault::Cancelled)
    ));
}

/// CLDR alias expansion and extension ordering precede duplicate removal.
/// Filtering preserves full canonical requests and inherited indices.
#[test]
fn locale_lists() {
    let mut js = Fixture::new(&Policy::default());
    let old = js.text("iW");
    let hebrew = js.text("he");
    let legacy = js.text("ENG-LATN-us-U-NU-LATN-ca-gregory");
    let first = js.text("en-Latn-US-u-ca-gregory-nu-latn");
    let other = js.text("enoch");
    let en = js.text("en");
    let list = js.object(&[
        ("length", Value::Number(8.0)),
        ("1", old),
        ("2", hebrew),
        ("4", first),
        ("5", other),
        ("7", en),
    ]);
    let proto = js.object(&[("3", legacy)]);
    assert!(
        js.heap
            .set_prototype(&js.host, &mut js.budget, id(list), Some(id(proto)))
            .unwrap()
    );
    let canonical = js.invoke(
        IntlMethod::GetCanonicalLocales,
        Value::Null,
        &[list, Value::Null],
    );
    assert_eq!(js.get(canonical, "length"), Value::Number(4.0));
    assert_eq!(js.get(canonical, "0"), hebrew);
    assert_eq!(js.get(canonical, "1"), first);
    assert_eq!(js.get(canonical, "2"), other);
    assert_eq!(js.get(canonical, "3"), en);
    assert_eq!(
        js.heap.prototype(id(canonical)).unwrap(),
        Some(js.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let key = js
        .heap
        .find_index(&js.host, &mut js.budget, 1)
        .unwrap()
        .unwrap();
    let descriptor = js
        .heap
        .own(
            &js.host,
            &mut js.budget,
            id(canonical),
            PropertyKey::String(key),
        )
        .unwrap()
        .unwrap();
    assert!(descriptor.configurable && descriptor.enumerable);
    assert!(
        matches!(descriptor.kind, jillclimb_property::Kind::Data { value, writable: true } if value == first)
    );
    for matcher in ["lookup", "best fit"] {
        let matcher = js.text(matcher);
        let options = js.object(&[("localeMatcher", matcher)]);
        let supported = js.invoke(
            IntlMethod::SupportedLocalesOf,
            Value::Null,
            &[list, options],
        );
        assert_eq!(js.get(supported, "length"), Value::Number(2.0));
        assert_eq!(js.get(supported, "0"), first);
        assert_eq!(js.get(supported, "1"), en);
    }
    let segmenter = result(js.construct(&[list]));
    let resolved = js.invoke(IntlMethod::ResolvedOptions, segmenter, &[]);
    assert_eq!(js.get(resolved, "locale"), en);
    assert_eq!(js.get(list, "1"), old);
    assert_eq!(js.get(list, "3"), legacy);
}

/// Locale errors win over invalid matcher options. An absent request
/// still requires option validation, and primitive options are boxed.
#[test]
fn locale_filter_order() {
    let mut js = Fixture::new(&Policy::default());
    let method = IntlMethod::SupportedLocalesOf;
    let bad = js.text("x-a");
    let en = js.text("en");
    let invalid = js.object(&[("length", Value::Number(2.0)), ("0", en), ("1", bad)]);
    assert_eq!(
        js.method(method, Value::Null, &[invalid, Value::Null])
            .unwrap(),
        RANGE_ERROR
    );
    assert_eq!(js.construct(&[invalid]), RANGE_ERROR);
    assert_eq!(
        js.method(method, Value::Null, &[Value::Undefined, Value::Null])
            .unwrap(),
        TYPE_ERROR
    );
    let options = js.object(&[("localeMatcher", Value::Null)]);
    assert_eq!(
        js.method(method, Value::Null, &[Value::Undefined, options])
            .unwrap(),
        RANGE_ERROR
    );
    let first = js.invoke(
        method,
        Value::Null,
        &[Value::Undefined, Value::Boolean(true)],
    );
    let second = js.invoke(method, Value::Null, &[]);
    assert_ne!(first, second);
    assert_eq!(js.get(first, "length"), Value::Number(0.0));
    let unsupported = js.text("IW-IL");
    let empty = js.invoke(method, Value::Null, &[unsupported]);
    assert_eq!(js.get(empty, "length"), Value::Number(0.0));
    assert!(
        js.heap
            .find(&js.host, &mut js.budget, &b"he-IL".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Refusal unwinds reservations before publishing any locale result.
/// Terminal exhaustion during publication discards the array and its tags.
#[test]
fn failed_locale_publication() {
    let method = IntlMethod::GetCanonicalLocales;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let input = js.text("SH-X-abcdef01-abcdef02-abcdef03-abcdef04");
        let memory = js.budget.used(Resource::MemoryBytes);
        js.host.refuse.store(true, Relaxed);
        assert!(matches!(
            js.method(method, Value::Null, &[input]),
            Err(Fault::Host(_))
        ));
        assert_eq!(memory, js.budget.used(Resource::MemoryBytes));
        js.host.refuse.store(false, Relaxed);
        let array = js.invoke(method, Value::Null, &[input]);
        assert_eq!(
            js.get(array, "0"),
            js.text("sr-Latn-x-abcdef01-abcdef02-abcdef03-abcdef04")
        );
    }
    let mut policy = Policy::permissive();
    let mut js = Fixture::new(&policy);
    let original = js.text("sh");
    let object = js.invoke(method, Value::Null, &[original]);
    let boundary = js.budget.used(Resource::Fuel);
    let Value::String(tag) = js.get(object, "0") else {
        panic!("tag")
    };
    policy.set(
        Resource::Fuel,
        jillclimb_policy::Limit::Finite(boundary - 1),
    );
    let mut js = Fixture::new(&policy);
    let original = js.text("sh");
    assert!(matches!(
        js.method(method, Value::Null, &[original]),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(matches!(js.heap.kind(id(object)), Err(Fault::InvalidState)));
    assert!(matches!(js.heap.string(tag), Err(Fault::InvalidState)));
}

/// Enumeration includes former currencies with translated names. Refused
/// backing storage must roll back before the same request can succeed.
#[test]
fn supported_values() {
    let method = IntlMethod::SupportedValuesOf;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let currency = js.text("currency");
        let memory = js.budget.used(Resource::MemoryBytes);
        js.host.refuse.store(true, Relaxed);
        assert!(matches!(
            js.method(method, Value::Null, &[currency]),
            Err(Fault::Host(_))
        ));
        assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
        js.host.refuse.store(false, Relaxed);
        let codes = js.invoke(method, Value::Null, &[currency]);
        assert_eq!(js.get(codes, "length"), Value::Number(306.0));
        assert_eq!(js.get(codes, "0"), js.text("ADP"));
        assert_eq!(js.get(codes, "1"), js.text("AED"));
        assert_eq!(js.get(codes, "303"), js.text("ZWG"));
        assert_eq!(js.get(codes, "305"), js.text("ZWR"));
        let key = js.text("calendar");
        let calendars = js.invoke(method, Value::Null, &[key]);
        assert_eq!(js.get(calendars, "length"), Value::Number(16.0));
        assert_eq!(js.get(calendars, "0"), js.text("buddhist"));
        assert_eq!(js.get(calendars, "15"), js.text("roc"));
        assert_eq!(js.method(method, Value::Null, &[]).unwrap(), RANGE_ERROR);
    }
}

/// A genuine Locale is a singleton even with a misleading length.
/// Indexed Locale elements use their internal tag and deduplicate strings.
#[test]
fn locale_objects() {
    let mut js = Fixture::new(&Policy::default());
    let tag = js.text("en-GB-u-nu-latn");
    let Value::String(text) = tag else {
        panic!("string")
    };
    let object = js.object(&[
        ("length", Value::Number(2.0)),
        ("0", Value::Null),
        ("toString", Value::Null),
    ]);
    ready(js.heap.reserve(&js.host, &mut js.budget, 1, 0)).unwrap();
    let object = Value::Object(
        js.heap
            .batch()
            .commit_locale(&js.host, &mut js.budget, text, Some(id(object)))
            .unwrap(),
    );
    let list = js.object(&[("length", Value::Number(2.0)), ("0", object), ("1", tag)]);
    for argument in [object, list] {
        let supported = js.invoke(IntlMethod::SupportedLocalesOf, Value::Null, &[argument]);
        assert_eq!(js.get(supported, "length"), Value::Number(1.0));
        assert_eq!(js.get(supported, "0"), tag);
    }
}

/// A boxed primitive can inherit an indexed locale and a matcher. Its
/// temporary wrappers disappear when validation fails.
#[test]
fn inherited_primitive() {
    let mut js = Fixture::new(&Policy::default());
    let requested = js.text("en");
    let props = js.object(&[
        ("length", Value::Number(1.0)),
        ("0", requested),
        ("localeMatcher", Value::Null),
    ]);
    let prototype = js.heap.intrinsic(Intrinsic::BooleanPrototype).unwrap();
    assert!(
        js.heap
            .set_prototype(&js.host, &mut js.budget, prototype, Some(id(props)))
            .unwrap()
    );
    let value = Value::Boolean(true);
    let all = js.invoke(IntlMethod::GetCanonicalLocales, Value::Null, &[value]);
    assert_eq!(js.get(all, "0"), requested);
    ready(js.heap.reserve(&js.host, &mut js.budget, 1, 0)).unwrap();
    let expected = js
        .heap
        .batch()
        .create_object(&js.host, &mut js.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(
        js.method(IntlMethod::SupportedLocalesOf, Value::Null, &[value, value])
            .unwrap(),
        RANGE_ERROR
    );
    assert!(matches!(js.heap.kind(expected), Err(Fault::InvalidState)));
}

/// Canonicalization skips holes but rejects a present undefined value,
/// including an inherited one. A later error prevents partial publication.
#[test]
fn sparse_request_publication() {
    let method = IntlMethod::GetCanonicalLocales;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let first = js.text("EN-us");
        let malformed = js.text("en--gb");
        let length = ("length", Value::Number(4.0));
        let holes = js.object(&[length]);
        let valid = js.object(&[length, ("3", first)]);
        let invalid = js.object(&[length, ("0", first), ("3", malformed)]);
        let inherited = js.object(&[length, ("0", first)]);
        let own = js.object(&[("3", Value::Undefined), length]);
        assert!(
            js.heap
                .set_prototype(&js.host, &mut js.budget, id(inherited), Some(id(own)))
                .unwrap()
        );
        let memory = js.budget.used(Resource::MemoryBytes);
        js.host.refuse.store(true, Relaxed);
        for (request, expected) in [
            (invalid, RANGE_ERROR),
            (inherited, TYPE_ERROR),
            (own, TYPE_ERROR),
            (Value::Null, TYPE_ERROR),
        ] {
            assert_eq!(
                js.method(method, Value::Null, &[request]).unwrap(),
                expected
            );
        }
        assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
        assert!(
            js.heap
                .find(&js.host, &mut js.budget, &b"en-US".map(u16::from))
                .unwrap()
                .is_none()
        );
        js.host.refuse.store(false, Relaxed);
        let empty = js.invoke(method, Value::Null, &[holes]);
        assert_eq!(js.get(empty, "length"), Value::Number(0.0));
        let selected = js.invoke(method, Value::Null, &[valid]);
        assert_eq!(js.get(selected, "length"), Value::Number(1.0));
        assert_eq!(js.get(selected, "0"), js.text("en-US"));
    }
}

/// Borrowed inspection publishes no canonical spelling. Refusal permits
/// retry and cancellation inside the callback discards even a valid result.
#[test]
fn selected_locale_inspection() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut js = Fixture::new(&policy);
        let Value::String(request) = js.text("EN-Us-X-ABCDEFG1-ABCDEFG2-ABCDEFG3-ABCDEFG4") else {
            panic!("expected a string")
        };
        let expected = b"en-US-x-abcdefg1-abcdefg2-abcdefg3-abcdefg4".map(u16::from);
        let memory = js.budget.used(Resource::MemoryBytes);
        js.host.refuse.store(true, Relaxed);
        let absent = js.inspect(None, |_, _| panic!("inspected an absent request"));
        assert_eq!(absent.unwrap(), None);
        let refused = js.inspect(Some(request), |_, _| {
            panic!("inspected a refused reservation")
        });
        assert!(matches!(refused, Err(Fault::Host(e)) if e.kind() == io::ErrorKind::OutOfMemory));
        assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
        js.host.refuse.store(false, Relaxed);
        let result = js.inspect(Some(request), |_, tag| {
            assert_eq!(tag, expected);
            Ok(())
        });
        assert_eq!(result.unwrap(), Some(()));
        let unpublished = js
            .heap
            .batch()
            .intern(&js.host, &mut js.budget, &expected)
            .unwrap();
        assert!(matches!(
            js.heap.string(unpublished),
            Err(Fault::InvalidState)
        ));
        let denied = js.inspect(Some(request), |_, tag| {
            assert_eq!(tag, expected);
            Err(Fault::Host(io::ErrorKind::PermissionDenied.into()))
        });
        assert!(
            matches!(denied, Err(Fault::Host(e)) if e.kind() == io::ErrorKind::PermissionDenied)
        );
        assert!(matches!(
            js.heap.string(unpublished),
            Err(Fault::InvalidState)
        ));
        let cancelled = js.inspect(Some(request), |host, tag| {
            assert_eq!(tag, expected);
            host.cancel.store(true, Relaxed);
            Ok(())
        });
        assert!(matches!(cancelled, Err(Fault::Cancelled)));
        assert!(matches!(
            js.heap.string(unpublished),
            Err(Fault::InvalidState)
        ));
        js.host.cancel.store(false, Relaxed);
        assert!(matches!(js.budget.check(&js.host), Err(Fault::Cancelled)));
    }
}
