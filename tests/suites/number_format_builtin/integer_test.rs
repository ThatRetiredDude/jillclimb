//! Exact integer formatting and lifetime of its temporary storage.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::fmt;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_number_format_builtin::{Output, Values, format_with_integers};
use jillclimb_number_style::{
    DigitOptions, Grouping, Notation, Options, PluralKind, PluralOptions, Precision, Range,
    RoundingMode, Style,
};
use jillclimb_numbering_system::System;
use jillclimb_policy::{Budget, Fault, Host, OwnedBudget, Policy, Resource};
use jillclimb_value::{SymbolId, Value};

struct Fixture {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    integers: BigInts<Local>,
}

impl Fixture {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self {
            budget,
            heap,
            integers: BigInts::new(),
        }
    }

    fn integer(&mut self, spelling: &str) -> Value {
        let units: Vec<_> = spelling.encode_utf16().collect();
        let id = ready(jillclimb_bigint_ops::from_string(
            &Local,
            &mut self.budget,
            &mut self.integers,
            &units,
        ))
        .unwrap()
        .unwrap();
        Value::BigInt(id)
    }

    fn render(&mut self, options: Options, values: Values, output: Output) -> Value {
        let result = ready(format_with_integers(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &self.integers,
            options,
            values,
            output,
        ))
        .unwrap();
        let BuiltinStep::Return(value) = result else {
            panic!("{result:?}")
        };
        value
    }

    fn field(&mut self, object: Value, key: &str) -> Value {
        let Value::Object(id) = object else {
            panic!("missing result object")
        };
        jillclimb_locale_list::get_option(
            &Local,
            &mut self.budget,
            &self.heap,
            id,
            &key.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn read(&self, value: Value) -> String {
        let Value::String(id) = value else {
            panic!("missing result text")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

#[derive(Default)]
struct Provider {
    reply: Mutex<Reply>,
    cancelled: Arc<AtomicBool>,
}

impl Host for Provider {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl BigIntHost for Provider {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Vec<u32>, fmt::Error> {
        Ok(vec![u32::MAX; count])
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Units;

    async fn heap_slots(&self, count: usize) -> Result<Vec<HeapSlot>, fmt::Error> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Units, fmt::Error> {
        let reply = core::mem::take(&mut *self.reply.lock().unwrap());
        let (size, later, flag) = match reply {
            Reply::Ready => (count, None, None),
            Reply::Refuse => return Err(fmt::Error),
            Reply::Short => (0, None, None),
            Reply::Shrink => (count, Some(count.checked_sub(1).unwrap()), None),
            Reply::Grow => (count, Some(count.checked_add(1).unwrap()), None),
            Reply::Pending => return pending().await,
            Reply::CancelOnDrop => (count, None, Some(Arc::clone(&self.cancelled))),
        };
        Ok(Units {
            storage: vec![u16::MAX; size],
            later,
            checked: false,
            flag,
        })
    }
}

#[derive(Clone, Copy, Default)]
enum Reply {
    #[default]
    Ready,
    Refuse,
    Short,
    Shrink,
    Grow,
    Pending,
    CancelOnDrop,
}

struct Units {
    storage: Vec<u16>,
    later: Option<usize>,
    checked: bool,
    flag: Option<Arc<AtomicBool>>,
}

impl AsRef<[u16]> for Units {
    fn as_ref(&self) -> &[u16] {
        &self.storage
    }
}

impl AsMut<[u16]> for Units {
    fn as_mut(&mut self) -> &mut [u16] {
        if self.checked
            && let Some(size) = self.later.take()
        {
            self.storage.resize(size, u16::MAX);
        }
        self.checked = true;
        &mut self.storage
    }
}

impl Drop for Units {
    fn drop(&mut self) {
        if let Some(flag) = &self.flag {
            flag.store(true, Relaxed);
        }
    }
}

/// ECMA-402 `ToRawFixed` preserves exact multiples of the increment,
/// including percent values beyond a formatter's fixed-width precision.
#[test]
fn exact_increment() {
    let mut js = Fixture::new();
    let input = "6".repeat(34);
    let value = js.integer(&input);
    let options = Options {
        style: Style::Percent,
        grouping: Grouping::Off,
        mode: RoundingMode::HalfTrunc,
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 4, max: 4 }), 5000).unwrap(),
        ..Options::default()
    };
    let result = js.render(options, Values::Single(value), Output::Text);
    assert_eq!(js.read(result), format!("{input}00.0000%"));
    let input = format!("1{}1", "0".repeat(32));
    let value = js.integer(&input);
    let options = Options {
        grouping: Grouping::Off,
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 1, max: 1 }), 2).unwrap(),
        ..Options::default()
    };
    let result = js.render(options, Values::Single(value), Output::Text);
    assert_eq!(js.read(result), format!("{input}.0"));
}

/// Disabling grouping produces a single integer part even when its
/// localized supplementary digits exceed fixed-size number storage.
#[test]
fn wide_parts() {
    let mut js = Fixture::new();
    let input = "1234567890".repeat(52);
    let value = js.integer(&format!("-{input}"));
    let system = System::Mathbold;
    let expected: String = input
        .bytes()
        .map(|d| system.digit(d - b'0').unwrap())
        .collect();
    let options = Options {
        system,
        grouping: Grouping::Off,
        ..Options::default()
    };
    let count = js.heap.slot_count().unwrap();
    let result = js.render(options, Values::Single(value), Output::Text);
    assert_eq!(js.read(result), format!("-{expected}"));
    assert_eq!(js.heap.slot_count().unwrap(), count + 1);
    let parts = js.render(options, Values::Single(value), Output::Parts);
    assert_eq!(js.field(parts, "length"), Value::Number(2.0));
    let magnitude = js.field(parts, "1");
    let kind = js.field(magnitude, "type");
    assert_eq!(js.read(kind), "integer");
    let digits = js.field(magnitude, "value");
    assert_eq!(js.read(digits), expected);
    let result = js.render(
        Options {
            system,
            ..Options::default()
        },
        Values::Single(value),
        Output::Text,
    );
    let grouped = js.read(result);
    assert_eq!(grouped.replace(',', ""), format!("-{expected}"));
    assert_eq!(grouped.matches(',').count(), 173);
}

/// A mixed range compares rounded displays. A huge decimal String
/// overflows, while the same integer has a four-digit exponent.
#[test]
fn mixed_ranges() {
    let mut js = Fixture::new();
    let value = js.integer("42");
    let other = Value::Number(42.0);
    for range in [
        Values::Range(value, other),
        Values::Range(other, value),
        Values::Range(value, value),
    ] {
        let result = js.render(Options::default(), range, Output::Text);
        assert_eq!(js.read(result), "~42");
    }
    let input = format!("125{}", "0".repeat(998));
    let first = js.integer(&input);
    let second = js.integer(&format!("125{}1", "0".repeat(997)));
    let options = Options {
        notation: Notation::Scientific,
        mode: RoundingMode::HalfEven,
        digits: DigitOptions::new(1, Precision::Significant(Range { min: 2, max: 2 }), 1).unwrap(),
        ..Options::default()
    };
    let result = js.render(options, Values::Range(first, second), Output::Text);
    assert_eq!(js.read(result), "1.2E1000–1.3E1000");
    ready(js.heap.reserve(&Local, &mut js.budget, 1, input.len())).unwrap();
    let text = js.heap.intern_str(&Local, &mut js.budget, &input).unwrap();
    let result = js.render(
        options,
        Values::Range(first, Value::String(text)),
        Output::Text,
    );
    assert_eq!(js.read(result), "1.2E1000–∞");
}

/// Range categories depend on equality of the rounded, unsigned
/// decimal strings. Merely sharing a category does not imply equality.
#[test]
fn plural_ranges() {
    let mut js = Fixture::new();
    let one = js.integer("-1");
    let large = js.integer("9007199254740993");
    let settings = PluralOptions::default().numeric();
    for (values, kind, expected) in [
        (
            Values::Range(one, Value::Number(1.000_1)),
            PluralKind::Cardinal,
            "one",
        ),
        (Values::Range(large, large), PluralKind::Ordinal, "few"),
        (
            Values::Range(large, Value::Number(3.0)),
            PluralKind::Ordinal,
            "other",
        ),
        (
            Values::Single(Value::Number(f64::NAN)),
            PluralKind::Cardinal,
            "other",
        ),
    ] {
        let rules = PluralOptions {
            kind,
            ..PluralOptions::default()
        };
        let result = js.render(settings, values, Output::Plural(rules.selector()));
        assert_eq!(js.read(result), expected);
    }
}

/// Failed and abandoned reservations are retryable. Cancellation from
/// releasing the scratch buffer rolls back even a fully rendered string.
#[test]
fn scratch_lifetime() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let mut integers = BigInts::new();
        let id = ready(integers.intern64(&host, &mut budget, 123_456, false)).unwrap();
        let values = Values::Single(Value::BigInt(id));
        ready(heap.reserve(&host, &mut budget, 2, 32)).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let options = Options::default();
        for (reply, expected) in [
            (Reply::Refuse, Fault::Host(fmt::Error)),
            (Reply::Short, Fault::Capacity),
            (Reply::Shrink, Fault::Capacity),
            (Reply::Grow, Fault::Capacity),
        ] {
            *host.reply.lock().unwrap() = reply;
            assert_eq!(
                ready(format_with_integers(
                    &host,
                    &mut budget,
                    &mut heap,
                    &integers,
                    options,
                    values,
                    Output::Text
                )),
                Err(expected)
            );
            assert_eq!(heap.slot_count().unwrap(), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        }
        *host.reply.lock().unwrap() = Reply::Pending;
        {
            let request = pin!(format_with_integers(
                &host,
                &mut budget,
                &mut heap,
                &integers,
                options,
                values,
                Output::Text
            ));
            assert!(
                request
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(heap.slot_count().unwrap(), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        let done = ready(format_with_integers(
            &host,
            &mut budget,
            &mut heap,
            &integers,
            options,
            values,
            Output::Text,
        ))
        .unwrap();
        let BuiltinStep::Return(Value::String(id)) = done else {
            panic!("{done:?}")
        };
        assert_eq!(heap.string(id).unwrap(), b"123,456".map(u16::from));
        *host.reply.lock().unwrap() = Reply::CancelOnDrop;
        let options = Options {
            grouping: Grouping::Off,
            ..options
        };
        assert_eq!(
            ready(format_with_integers(
                &host,
                &mut budget,
                &mut heap,
                &integers,
                options,
                values,
                Output::Text
            )),
            Err(Fault::Cancelled)
        );
        assert_eq!(heap.slot_count().unwrap(), 1);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}

/// Releasing integer scratch can cancel even a range that has an invalid endpoint.
/// Such cancellation must stay terminal through guest error conversion and retry.
#[test]
fn cancelled_invalid_range() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (bad, error) in [
            (Value::Number(f64::NAN), ErrorKind::Range),
            (Value::Symbol(SymbolId::new(0)), ErrorKind::Type),
        ] {
            for integer_first in [false, true] {
                let host = Provider::default();
                let mut budget = Budget::new(&policy);
                let mut heap = Heap::new();
                let mut integers = BigInts::new();
                let id = ready(integers.intern64(&host, &mut budget, 7, false)).unwrap();
                let good = Value::BigInt(id);
                let values = if integer_first {
                    Values::Range(good, bad)
                } else {
                    Values::Range(bad, good)
                };
                let bytes = budget.used(Resource::MemoryBytes);
                for (reply, expected) in [
                    (Reply::Ready, Ok(BuiltinStep::Error(error))),
                    (Reply::CancelOnDrop, Err(Fault::Cancelled)),
                ] {
                    *host.reply.lock().unwrap() = reply;
                    assert_eq!(
                        ready(format_with_integers(
                            &host,
                            &mut budget,
                            &mut heap,
                            &integers,
                            Options::default(),
                            values,
                            Output::Text,
                        )),
                        expected
                    );
                    assert_eq!(heap.slot_count().unwrap(), 0);
                    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                }
                host.cancelled.store(false, Relaxed);
                assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            }
        }
    }
}

/// A foreign integer table cannot publish a rival spelling in this heap.
#[test]
fn formatting_requires_the_integer_payer() {
    let mut owner = Fixture::new();
    let mut peer = Fixture::new();
    let value = owner.integer("12");
    let (Value::BigInt(first), Value::BigInt(rival)) = (value, peer.integer("37")) else {
        panic!("missing integer operands")
    };
    assert_eq!(first.index(), rival.index());
    assert_ne!(first, rival);
    let fuel = owner.budget.used(Resource::Fuel);
    let memory = owner.budget.used(Resource::MemoryBytes);
    let slots = owner.heap.slot_count().unwrap();
    let mixed = ready(format_with_integers(
        &Local,
        &mut owner.budget,
        &mut owner.heap,
        &peer.integers,
        Options::default(),
        Values::Single(value),
        Output::Text,
    ));
    assert!(matches!(mixed, Err(Fault::InvalidState)), "{mixed:?}");
    assert_eq!(owner.budget.used(Resource::Fuel), fuel);
    assert_eq!(owner.budget.used(Resource::MemoryBytes), memory);
    assert_eq!(owner.heap.slot_count().unwrap(), slots);
    let result = owner.render(Options::default(), Values::Single(value), Output::Text);
    assert_eq!(owner.read(result), "12");
}
