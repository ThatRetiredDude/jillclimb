#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_instance::{LastIndex, create};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Fixture {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Fixture {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn string(&mut self, text: &str) -> StringId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        self.heap
            .intern_str(&Local, &mut self.budget, text)
            .unwrap()
    }

    fn instance(&mut self, source: &str, flags: &str) -> ObjectId {
        let source = self.string(source);
        let flags = self.string(flags);
        let result = ready(create(
            &Local,
            &mut self.budget,
            &mut self.heap,
            source,
            flags,
        ))
        .unwrap();
        let BuiltinStep::Return(Value::Object(id)) = result else {
            panic!("expected a RegExp, got {result:?}")
        };
        id
    }

    fn define(&mut self, id: ObjectId, key: &str, desc: Descriptor) {
        let key = PropertyKey::String(self.string(key));
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
    }

    fn call(
        &mut self,
        receiver: Value,
        input: Value,
        limit: Value,
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        let args = [input, limit];
        let call = Call {
            receiver,
            args: &args,
            new_target: None,
        };
        let operation =
            jillclimb_regexp_split::call(&Local, &mut self.budget, &mut self.heap, call);
        assert!(size_of_val(&operation) <= 8192);
        ready(operation)
    }

    fn assert_syntax(&mut self, step: BuiltinStep, expected: &str) {
        jillclimb_heap_test_host::assert_intrinsic_error(&self.heap, step, ErrorKind::Syntax);
        let BuiltinStep::Throw(Value::Object(id)) = step else {
            panic!("expected a guest exception, got {step:?}");
        };
        let Some(Descriptor {
            configurable: true,
            enumerable: false,
            kind:
                Kind::Data {
                    value: Value::String(message),
                    writable: true,
                },
        }) = self
            .heap
            .own_units(&Local, &mut self.budget, id, &b"message".map(u16::from))
            .unwrap()
        else {
            panic!("expected an own error message");
        };
        assert_eq!(self.heap.string(message).unwrap(), units(expected));
    }

    fn split(&mut self, id: ObjectId, input: &str, limit: Value) -> Vec<Option<Vec<u16>>> {
        let input = Value::String(self.string(input));
        self.split_value(id, input, limit)
    }

    fn split_value(&mut self, id: ObjectId, input: Value, limit: Value) -> Vec<Option<Vec<u16>>> {
        let result = self.call(Value::Object(id), input, limit).unwrap();
        let BuiltinStep::Return(Value::Object(array)) = result else {
            panic!("expected an array, got {result:?}")
        };
        let ObjectKind::Array {
            length,
            writable: true,
        } = self.heap.kind(array).unwrap()
        else {
            panic!("expected an array with writable length")
        };
        assert_eq!(
            self.heap.prototype(array).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
        );
        let mut parts = Vec::new();
        for index in 0..length {
            let key = self
                .heap
                .find_index(&Local, &mut self.budget, index)
                .unwrap()
                .unwrap();
            let Some(Descriptor {
                configurable: true,
                enumerable: true,
                kind:
                    Kind::Data {
                        writable: true,
                        value,
                    },
            }) = self
                .heap
                .own(&Local, &mut self.budget, array, PropertyKey::String(key))
                .unwrap()
            else {
                panic!("missing own element {index}")
            };
            parts.push(match value {
                Value::Undefined => None,
                Value::String(text) => Some(self.heap.string(text).unwrap().to_vec()),
                _ => panic!("unexpected split element"),
            });
        }
        parts
    }
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Captures occupy own array indices even when unmatched. The converted
/// limit can truncate a sequence of captures, including after wraparound.
#[test]
fn captures_and_limit() {
    let mut f = Fixture::new();
    let id = f.instance("<(/)?([^<>]+)>", "dgy");
    let input = "a<B>c</B>";
    let expected = [
        Some(units("a")),
        None,
        Some(units("B")),
        Some(units("c")),
        Some(units("/")),
        Some(units("B")),
        Some(units("")),
    ];
    assert_eq!(f.split(id, input, Value::Undefined), expected);
    for (limit, count) in [
        (0.0, 0),
        (1.0, 1),
        (4_294_967_298.5, 2),
        (6.9, 6),
        (-1.0, 7),
    ] {
        assert_eq!(f.split(id, input, Value::Number(limit)), expected[..count]);
    }
}

/// Empty matches avoid leading and trailing separators. Both Unicode
/// flags advance by whole characters, preserving surrogate pairs.
#[test]
fn empty_matches() {
    let mut f = Fixture::new();
    for flags in ["u", "v"] {
        let id = f.instance("(?:)", flags);
        assert_eq!(
            f.split(id, "🐛X", Value::Undefined),
            [Some(units("🐛")), Some(units("X"))]
        );
        assert!(f.split(id, "", Value::Undefined).is_empty());
    }
    let id = f.instance("(?:)", "");
    assert_eq!(
        f.split(id, "🐛X", Value::Undefined),
        [Some(vec![0xd83d]), Some(vec![0xdc1b]), Some(units("X"))]
    );
    let id = f.instance("^|$", "g");
    assert_eq!(f.split(id, "ab", Value::Undefined), [Some(units("ab"))]);
    let id = f.instance("(?<=(b))c", "");
    assert_eq!(f.split(id, "", Value::Undefined), [Some(units(""))]);
    assert_eq!(
        f.split(id, "abc", Value::Undefined),
        [Some(units("ab")), Some(units("b")), Some(units(""))]
    );
}

/// A fresh native splitter ignores an own exec override and read-only
/// lastIndex. An inherited callable override cannot be replayed.
#[test]
fn original_and_splitter() {
    let mut f = Fixture::new();
    let id = f.instance(",", "");
    let ctor = Value::Object(f.heap.intrinsic(Intrinsic::RegExp).unwrap());
    f.define(id, "exec", Descriptor::data(ctor));
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
    f.define(
        id,
        "lastIndex",
        Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: symbol,
                writable: false,
            },
        },
    );
    assert_eq!(
        f.split(id, ",a,,", Value::Undefined),
        [
            Some(units("")),
            Some(units("a")),
            Some(units("")),
            Some(units(""))
        ]
    );
    let last = LastIndex::get(&Local, &mut f.budget, &f.heap, id).unwrap();
    assert_eq!(last.value, symbol);
    assert!(!last.writable());

    let proto = f.heap.intrinsic(Intrinsic::RegExpPrototype).unwrap();
    f.define(proto, "exec", Descriptor::data(ctor));
    assert!(f.split(id, "", Value::Number(0.0)).is_empty());
    let input = Value::String(f.string(""));
    assert!(matches!(
        f.call(Value::Object(id), input, Value::Undefined),
        Err(Fault::Unsupported)
    ));
    f.define(proto, "exec", Descriptor::data(Value::Null));
    assert_eq!(
        f.split(id, "b,c", Value::Undefined),
        [Some(units("b")), Some(units("c"))]
    );
}

/// Input coercion precedes construction. Construction precedes limit
/// coercion and still validates flags when the limit is zero.
#[test]
fn abrupt_order() {
    let mut f = Fixture::new();
    let id = f.instance("x", "");
    let input = Value::String(f.string("xyz"));
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
    let receiver = Value::Object(id);
    let type_error = BuiltinStep::Error(ErrorKind::Type);
    assert_eq!(f.call(Value::Null, input, Value::Null).unwrap(), type_error);
    assert_eq!(f.call(receiver, input, symbol).unwrap(), type_error);
    let invalid = Value::String(f.string("uu"));
    f.define(id, "flags", Descriptor::data(invalid));
    assert_eq!(f.call(receiver, symbol, Value::Null).unwrap(), type_error);
    for limit in [symbol, Value::Number(0.0)] {
        let step = f.call(receiver, input, limit).unwrap();
        f.assert_syntax(step, "invalid RegExp flags");
    }
}

/// Full Unicode matching never retries a failed lookahead inside a pair.
/// Case folding and lookbehind also apply to members of v-mode string sets.
#[test]
fn unicode_assertions_and_string_sets() {
    let mut f = Fixture::new();
    for flags in ["u", "v"] {
        let id = f.instance("(?!.)", flags);
        assert_eq!(f.split(id, "🐛", Value::Undefined), [Some(units("🐛"))]);
    }
    let id = f.instance(r"[\q{a}]", "iv");
    assert_eq!(
        f.split(id, "A", Value::Undefined),
        [Some(units("")), Some(units(""))]
    );
    let id = f.instance(r"(?<=([\q{ab}]))c", "v");
    assert_eq!(
        f.split(id, "abc", Value::Undefined),
        [Some(units("ab")), Some(units("ab")), Some(units("")),]
    );
}

/// Pattern depth consumes host scratch independently of the native stack.
/// Backtracking and staged split output must fit on a 64 KiB test thread.
#[test]
fn small_native_stack() {
    let worker = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut f = Fixture::new();
            let source = format!("{}a|ab{}c", "(".repeat(4000), ")".repeat(4000));
            let id = f.instance(&source, "u");
            assert_eq!(
                f.split(id, "!abc", Value::Number(2.0)),
                [Some(units("!")), Some(units("ab"))]
            );
        })
        .unwrap();
    worker.join().unwrap();
}

/// Neither a private matcher, sorted flags nor a converted input survives
/// late conversion failure. A zero limit publishes only an empty array.
#[test]
fn private_matcher_rollback() {
    let mut f = Fixture::new();
    let id = f.instance("2", "ygd");
    let input = Value::Number(1234.0);
    let invalid = Value::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
    let start = f.heap.slot_count().unwrap();
    for _ in 0..4 {
        assert_eq!(
            f.call(Value::Object(id), input, invalid).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(f.heap.slot_count().unwrap(), start);
    }
    assert!(f.split_value(id, input, Value::Null).is_empty());
    assert_eq!(f.heap.slot_count().unwrap(), start + 1);
    assert_eq!(
        f.split_value(id, input, Value::Undefined),
        [Some(units("1")), Some(units("34"))]
    );
    assert_eq!(
        f.split_value(id, Value::Boolean(false), Value::Undefined),
        [Some(units("false"))]
    );
}

/// RegExp-like receivers supply their source property. An invalid
/// source conversion precedes even an excessively long flags string.
#[test]
fn generic_source() {
    let mut f = Fixture::new();
    ready(f.heap.reserve(&Local, &mut f.budget, 2, 0)).unwrap();
    let id = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let symbol = f.heap.well_known(WellKnownSymbol::Match).unwrap();
    assert!(
        f.heap
            .define(
                &Local,
                &mut f.budget,
                id,
                PropertyKey::Symbol(symbol),
                Descriptor::data(Value::Boolean(true)).into()
            )
            .unwrap()
    );
    let flags = Value::String(f.string(""));
    f.define(id, "flags", Descriptor::data(flags));
    assert_eq!(
        f.split(id, "ab", Value::Undefined),
        [Some(units("a")), Some(units("b"))]
    );
    f.define(id, "source", Descriptor::data(Value::Number(23.0)));
    assert_eq!(
        f.split_value(id, Value::Number(1234.0), Value::Undefined),
        [Some(units("1")), Some(units("4"))]
    );

    // Invalid source wins over limit conversion, even with a zero limit.
    let bad_source = Value::String(f.string("[z-a]"));
    f.define(id, "source", Descriptor::data(bad_source));
    for limit in [Value::Symbol(symbol), Value::Number(0.0)] {
        let step = f.call(Value::Object(id), Value::Null, limit).unwrap();
        f.assert_syntax(step, "character class range is reversed");
    }

    let flags = Value::String(f.string(&"g".repeat(40)));
    f.define(id, "flags", Descriptor::data(flags));
    f.define(id, "source", Descriptor::data(Value::Symbol(symbol)));
    assert_eq!(
        f.call(Value::Object(id), Value::Null, Value::Null).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
    f.define(id, "source", Descriptor::data(Value::Undefined));
    let step = f.call(Value::Object(id), Value::Null, Value::Null).unwrap();
    f.assert_syntax(step, "invalid RegExp flags");
}
