#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_instance::{create, read};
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

    fn pattern(&mut self, source: &str, flags: &str) -> ObjectId {
        let pattern = self.string(source);
        let flags = self.string(flags);
        let result = ready(create(
            &Local,
            &mut self.budget,
            &mut self.heap,
            pattern,
            flags,
        ))
        .unwrap();
        object(result)
    }

    fn get(&mut self, id: ObjectId, name: &str) -> Value {
        read(
            &Local,
            &mut self.budget,
            &self.heap,
            id,
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn property(&mut self, id: ObjectId, name: &str, descriptor: Descriptor) {
        let key = PropertyKey::String(self.string(name));
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn last(&mut self, id: ObjectId, value: Value, writable: bool) {
        self.property(
            id,
            "lastIndex",
            Descriptor {
                configurable: false,
                enumerable: false,
                kind: Kind::Data { value, writable },
            },
        );
    }

    fn call(
        &mut self,
        id: ObjectId,
        method: RegExpMethod,
        arg: Value,
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        let args = [arg];
        let call = Call {
            receiver: Value::Object(id),
            args: &args,
            new_target: None,
        };
        let future =
            jillclimb_regexp_symbols::call(&Local, &mut self.budget, &mut self.heap, method, call);
        assert!(size_of_val(&future) <= 8192);
        ready(future)
    }
}

fn object(result: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = result else {
        panic!("{result:?}")
    };
    id
}

/// A non-global match returns captures; a global match returns only
/// complete substrings from index zero, clearing lastIndex even on a miss.
#[test]
fn global_and_single() {
    let mut f = Fixture::new();
    let text = Value::String(f.string("ABCAb"));
    let single = f.pattern("(a)(b)", "i");
    let array = object(f.call(single, RegExpMethod::Match, text).unwrap());
    assert_eq!(f.get(array, "length"), Value::Number(3.0));
    assert_eq!(f.get(array, "input"), text);
    assert_eq!(f.get(array, "1"), Value::String(f.string("A")));
    let all = f.pattern("(a)(b)", "ig");
    f.last(all, Value::Number(42.0), true);
    let array = object(f.call(all, RegExpMethod::Match, text).unwrap());
    assert_eq!(f.get(array, "length"), Value::Number(2.0));
    assert_eq!(f.get(array, "0"), Value::String(f.string("AB")));
    assert_eq!(f.get(array, "1"), Value::String(f.string("Ab")));
    assert_eq!(f.get(array, "input"), Value::Undefined);
    assert!(f.get(all, "lastIndex").same_value(Value::Number(0.0)));
    f.last(all, Value::Number(-0.0), true);
    assert_eq!(
        f.call(all, RegExpMethod::Match, Value::Null).unwrap(),
        BuiltinStep::Return(Value::Null)
    );
    assert!(f.get(all, "lastIndex").same_value(Value::Number(0.0)));
}

/// Empty matches advance by code points with u or v, and by code
/// units otherwise. An overridden flags string affects this iteration.
#[test]
fn empty_matches() {
    let mut f = Fixture::new();
    let text = Value::String(f.string("🐛"));
    for (flags, observed, want) in [
        ("g", None, 3),
        ("gu", None, 2),
        ("gv", None, 2),
        ("g", Some("uvgg?"), 2),
    ] {
        let id = f.pattern("(?:)", flags);
        if let Some(observed) = observed {
            let value = Value::String(f.string(observed));
            f.property(id, "flags", Descriptor::data(value));
        }
        let array = object(f.call(id, RegExpMethod::Match, text).unwrap());
        assert_eq!(f.get(array, "length"), Value::Number(f64::from(want)));
        for i in 0..want {
            let key = i.to_string();
            assert_eq!(f.get(array, &key), Value::String(f.string("")));
        }
        assert!(f.get(id, "lastIndex").same_value(Value::Number(0.0)));
    }
}

/// Search restores any previous value without coercing it and starts
/// a sticky pattern at zero, preserving UTF-16 offsets.
#[test]
fn search_restores() {
    let mut f = Fixture::new();
    let text = Value::String(f.string("🐛a"));
    let symbol = f.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    for (flags, want) in [("gu", 2.0), ("y", -1.0), ("", 2.0)] {
        let id = f.pattern("a", flags);
        for before in [
            Value::Number(-0.0),
            Value::Symbol(symbol),
            Value::Object(id),
        ] {
            f.last(id, before, true);
            assert_eq!(
                f.call(id, RegExpMethod::Search, text).unwrap(),
                BuiltinStep::Return(Value::Number(want))
            );
            assert!(f.get(id, "lastIndex").same_value(before));
        }
    }
}

/// Search needs no write only for a non-tracking pattern at positive
/// zero. Assignment to a read-only lastIndex otherwise throws.
#[test]
fn readonly_index() {
    let mut f = Fixture::new();
    let text = Value::String(f.string("b"));
    let error = BuiltinStep::Error(ErrorKind::Type);
    for (flags, initial, want) in [
        ("", 0.0, BuiltinStep::Return(Value::Number(-1.0))),
        ("", -0.0, error),
        ("g", 0.0, error),
        ("y", 0.0, error),
    ] {
        let id = f.pattern("a", flags);
        f.last(id, Value::Number(initial), false);
        assert_eq!(f.call(id, RegExpMethod::Search, text).unwrap(), want);
        if flags == "g" {
            assert_eq!(f.call(id, RegExpMethod::Match, text).unwrap(), error);
        }
        assert!(f.get(id, "lastIndex").same_value(Value::Number(initial)));
    }
}

/// A generic symbol receiver can observe the reset before native exec
/// rejects it. Custom callables cannot be silently bypassed.
#[test]
fn generic_receiver() {
    let mut f = Fixture::new();
    let flags = Value::String(f.string("g"));
    for method in [RegExpMethod::Search, RegExpMethod::Match] {
        ready(f.heap.reserve(&Local, &mut f.budget, 1, 0)).unwrap();
        let id = f
            .heap
            .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, None)
            .unwrap();
        f.property(id, "flags", Descriptor::data(flags));
        assert_eq!(
            f.call(id, method, Value::Undefined).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert!(f.get(id, "lastIndex").same_value(Value::Number(0.0)));
    }
    let id = f.pattern("f", "g");
    let callable = f.heap.intrinsic(Intrinsic::RegExp).unwrap();
    f.property(id, "exec", Descriptor::data(Value::Object(callable)));
    assert!(matches!(
        f.call(id, RegExpMethod::Match, Value::Boolean(false)),
        Err(Fault::Unsupported)
    ));
}

/// A null search receiver produces fresh `TypeError` objects with a shared message.
/// Other rejections publish no slots, and all preserve the prior match.
#[test]
fn rejected_calls_keep_history() {
    let mut f = Fixture::new();
    let id = f.pattern("(a)", "g");
    let input = Value::String(f.string("ba"));
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let initial = f.heap.regexp_history().unwrap();
    f.last(id, Value::Number(4.0), true);
    assert_eq!(
        f.call(id, RegExpMethod::Search, input).unwrap(),
        BuiltinStep::Return(Value::Number(1.0))
    );
    let history = f.heap.regexp_history().unwrap();
    assert_ne!(history, initial);
    let error = BuiltinStep::Error(ErrorKind::Type);
    // A flags object would require guest coercion. Converting the subject first
    // must still reject a symbol without asking the VM to resume the call.
    f.property(id, "flags", Descriptor::data(Value::Object(id)));
    let reject_null = |f: &mut Fixture, method| {
        let call = Call {
            receiver: Value::Null,
            args: &[Value::Object(id)],
            new_target: None,
        };
        ready(jillclimb_regexp_symbols::call(
            &Local,
            &mut f.budget,
            &mut f.heap,
            method,
            call,
        ))
        .unwrap()
    };
    let key: Vec<_> = "message".encode_utf16().collect();
    let text: Vec<_> = "RegExp search: receiver must be an object"
        .encode_utf16()
        .collect();
    let prototype = f.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap();
    let mut first = None;
    let mut slots = f.heap.slot_count().unwrap();
    // Each throw adds the error object and its own property. Only the
    // first throw also needs a slot for the interned message.
    for added in [3, 2] {
        let result = reject_null(&mut f, RegExpMethod::Search);
        let BuiltinStep::Throw(Value::Object(thrown)) = result else {
            panic!("expected a guest error object, got {result:?}");
        };
        slots += added;
        assert_eq!(f.heap.slot_count().unwrap(), slots);
        assert_eq!(f.heap.kind(thrown).unwrap(), ObjectKind::Error);
        assert_eq!(f.heap.prototype(thrown).unwrap(), Some(prototype));
        let descriptor = f
            .heap
            .own_units(&Local, &mut f.budget, thrown, &key)
            .unwrap()
            .unwrap();
        assert!(descriptor.configurable);
        assert!(!descriptor.enumerable);
        let Kind::Data {
            value: Value::String(message),
            writable: true,
        } = descriptor.kind
        else {
            panic!("unexpected own message descriptor {descriptor:?}");
        };
        assert_eq!(f.heap.string(message).unwrap(), text);
        if let Some((previous, shared)) = first {
            assert_ne!(thrown, previous);
            assert_eq!(message, shared);
        } else {
            first = Some((thrown, message));
        }
        assert_eq!(f.get(id, "lastIndex"), Value::Number(4.0));
        assert_eq!(f.heap.regexp_history().unwrap(), history);
    }
    assert_eq!(reject_null(&mut f, RegExpMethod::Match), error);
    assert_eq!(f.heap.slot_count().unwrap(), slots);
    for method in [RegExpMethod::Search, RegExpMethod::Match] {
        assert_eq!(f.call(id, method, symbol).unwrap(), error);
        assert_eq!(f.heap.slot_count().unwrap(), slots);
    }
    assert!(matches!(
        f.call(id, RegExpMethod::Match, input),
        Err(Fault::Unsupported)
    ));
    f.property(id, "flags", Descriptor::data(symbol));
    assert_eq!(f.call(id, RegExpMethod::Match, input).unwrap(), error);
    assert!(matches!(
        f.call(id, RegExpMethod::Exec, input),
        Err(Fault::InvalidState)
    ));
    assert_eq!(f.get(id, "lastIndex"), Value::Number(4.0));
    assert_eq!(f.heap.regexp_history().unwrap(), history);
    assert_eq!(f.heap.slot_count().unwrap(), slots);
}

/// A generic receiver with a frozen index must reject the required reset
/// before resolving its custom exec. Search distinguishes -0 from +0.
#[test]
fn generic_reset_precedes_exec() {
    let mut f = Fixture::new();
    let flags = Value::String(f.string("g"));
    let callable = Value::Object(f.heap.intrinsic(Intrinsic::RegExp).unwrap());
    ready(f.heap.reserve(&Local, &mut f.budget, 1, 0)).unwrap();
    let id = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, None)
        .unwrap();
    f.property(id, "flags", Descriptor::data(flags));
    f.property(id, "exec", Descriptor::data(callable));
    f.last(id, Value::Number(-0.0), false);
    for method in [RegExpMethod::Search, RegExpMethod::Match] {
        assert_eq!(
            f.call(id, method, Value::Undefined).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert!(f.get(id, "lastIndex").same_value(Value::Number(-0.0)));
        assert_eq!(f.get(id, "exec"), callable);
    }
}

/// A guest can request repeated matches without advancing native exec.
/// Fuel exhaustion stays terminal and the original index survives.
#[test]
fn metered_iteration() {
    let mut f = Fixture::new();
    let id = f.pattern("a", "");
    let flag = Value::String(f.string("g"));
    let text = Value::String(f.string("a"));
    f.property(id, "flags", Descriptor::data(flag));
    f.last(id, Value::Number(12.0), true);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(10000));
    f.budget = Budget::new(&policy);
    f.heap = ready(f.heap.duplicate(&Local, f.budget.host_setup().budget())).unwrap();
    let bytes = f.budget.used(Resource::MemoryBytes);
    assert_eq!(f.budget.used(Resource::Fuel), 0);
    assert!(matches!(
        f.call(id, RegExpMethod::Match, text),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(f.budget.used(Resource::MemoryBytes), bytes);
    f.budget = Budget::new(&Policy::permissive());
    f.heap = ready(f.heap.duplicate(&Local, &mut f.budget)).unwrap();
    assert_eq!(f.get(id, "lastIndex"), Value::Number(12.0));
}

/// matchAll clones the receiver and copies its starting position once.
/// Iteration remains lazy and returns captures from the independent matcher.
#[test]
fn copied_index_and_captures() {
    let mut f = Fixture::new();
    let id = f.pattern("(?<letter>a)", "dgu");
    f.last(id, Value::Number(1.9), true);
    let input = Value::String(f.string("a🐛a"));
    let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
    assert_eq!(
        f.heap.prototype(iter).unwrap(),
        Some(
            f.heap
                .intrinsic(Intrinsic::RegExpStringIteratorPrototype)
                .unwrap()
        )
    );
    let ObjectKind::RegExpStringIterator {
        regexp,
        done: false,
        ..
    } = f.heap.kind(iter).unwrap()
    else {
        panic!()
    };
    assert_ne!(regexp, id);
    assert_eq!(f.get(regexp, "lastIndex"), Value::Number(1.0));
    f.last(id, Value::Number(-0.0), false);
    let ignored = Value::Symbol(f.heap.well_known(WellKnownSymbol::Match).unwrap());
    let first = object(f.call(iter, RegExpMethod::Next, ignored).unwrap());
    assert_eq!(f.get(first, "done"), Value::Boolean(false));
    let Value::Object(array) = f.get(first, "value") else {
        panic!()
    };
    assert_eq!(f.get(array, "index"), Value::Number(3.0));
    assert_eq!(f.get(array, "input"), input);
    let Value::Object(indices) = f.get(array, "indices") else {
        panic!()
    };
    let Value::Object(groups) = f.get(indices, "groups") else {
        panic!()
    };
    assert_eq!(f.get(groups, "letter"), f.get(indices, "1"));
    assert_eq!(f.get(regexp, "lastIndex"), Value::Number(4.0));
    let next = object(f.call(iter, RegExpMethod::Next, ignored).unwrap());
    assert_eq!(f.get(next, "done"), Value::Boolean(true));
    assert_eq!(f.get(next, "value"), Value::Undefined);
    assert!(f.get(regexp, "lastIndex").same_value(Value::Number(0.0)));
    assert!(f.get(id, "lastIndex").same_value(Value::Number(-0.0)));
    f.property(
        regexp,
        "exec",
        Descriptor::data(Value::Object(f.heap.intrinsic(Intrinsic::RegExp).unwrap())),
    );
    let final_result = object(f.call(iter, RegExpMethod::Next, ignored).unwrap());
    assert_ne!(next, final_result);
    assert_eq!(f.get(final_result, "done"), Value::Boolean(true));
}

/// Empty matches use full Unicode in both modes. Non-global direct
/// symbol calls yield at most once, including for sticky patterns.
#[test]
fn empty_and_single_iterators() {
    let mut f = Fixture::new();
    let input = Value::String(f.string("🐛"));
    for (flags, indices) in [
        ("g", &[0, 1, 2][..]),
        ("gu", &[0, 2]),
        ("gv", &[0, 2]),
        ("", &[0]),
        ("y", &[0]),
    ] {
        let id = f.pattern("", flags);
        let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
        for &index in indices {
            let result = object(f.call(iter, RegExpMethod::Next, Value::Undefined).unwrap());
            assert_eq!(f.get(result, "done"), Value::Boolean(false));
            let Value::Object(array) = f.get(result, "value") else {
                panic!()
            };
            assert_eq!(f.get(array, "index"), Value::Number(f64::from(index)));
            assert_eq!(f.get(array, "0"), Value::String(f.string("")));
        }
        let result = object(f.call(iter, RegExpMethod::Next, Value::Undefined).unwrap());
        assert_eq!(f.get(result, "done"), Value::Boolean(true));
    }
}

/// next checks the iterator brand and resolves exec at each live step.
/// The single result of a sticky non-global matcher updates both objects.
#[test]
fn lazy_dispatch() {
    let mut f = Fixture::new();
    let id = f.pattern("a", "y");
    let input = Value::String(f.string("aa"));
    assert_eq!(
        f.call(id, RegExpMethod::Next, input).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
    let initial = f.heap.kind(iter).unwrap();
    let ObjectKind::RegExpStringIterator {
        regexp,
        done: false,
        ..
    } = initial
    else {
        panic!()
    };
    let proto = f.heap.intrinsic(Intrinsic::RegExpPrototype).unwrap();
    let other = f.heap.intrinsic(Intrinsic::RegExp).unwrap();
    f.property(proto, "exec", Descriptor::data(Value::Object(other)));
    assert!(matches!(
        f.call(iter, RegExpMethod::Next, input),
        Err(Fault::Unsupported)
    ));
    assert_eq!(f.heap.kind(iter).unwrap(), initial);
    assert_eq!(f.get(regexp, "lastIndex"), Value::Number(0.0));
    f.property(proto, "exec", Descriptor::data(Value::Null));
    let step = object(f.call(iter, RegExpMethod::Next, input).unwrap());
    assert_eq!(f.get(step, "done"), Value::Boolean(false));
    assert!(matches!(
        f.heap.kind(iter).unwrap(),
        ObjectKind::RegExpStringIterator { done: true, .. }
    ));
    assert_eq!(f.get(regexp, "lastIndex"), Value::Number(1.0));
}

/// A failed last write discards the entire iterator step. The same
/// inclusive fuel boundary permits publication of both state changes.
#[test]
fn terminal_step_boundary() {
    let mut required = 0;
    for offset in [None, Some(1), Some(0)] {
        let mut policy = Policy::permissive();
        if let Some(offset) = offset {
            policy.set(
                Resource::Fuel,
                jillclimb_policy::Limit::Finite(required - offset),
            );
        }
        let mut budget = Budget::new(&policy);
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut f = Fixture { heap, budget };
        let id = f.pattern("(?<namedCapture>bb)", "dy");
        let input = Value::String(f.string("bbb"));
        let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
        let initial = f.heap.kind(iter).unwrap();
        let ObjectKind::RegExpStringIterator {
            regexp,
            done: false,
            ..
        } = initial
        else {
            panic!()
        };
        let outcome = f.call(iter, RegExpMethod::Next, Value::Undefined);
        if offset.is_none() {
            required = f.budget.used(Resource::Fuel);
        }
        let mut inspect = Budget::new(&Policy::permissive());
        let last = jillclimb_regexp_instance::LastIndex::get(&Local, &mut inspect, &f.heap, regexp)
            .unwrap();
        if offset == Some(1) {
            assert!(matches!(outcome, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(f.heap.kind(iter).unwrap(), initial);
            assert_eq!(last.value, Value::Number(0.0));
            assert!(
                f.heap
                    .find(&Local, &mut inspect, &b"namedCapture".map(u16::from))
                    .unwrap()
                    .is_none()
            );
        } else {
            let result = object(outcome.unwrap());
            assert_eq!(
                read(
                    &Local,
                    &mut inspect,
                    &f.heap,
                    result,
                    &b"done".map(u16::from)
                )
                .unwrap(),
                Value::Boolean(false)
            );
            assert!(matches!(
                f.heap.kind(iter).unwrap(),
                ObjectKind::RegExpStringIterator { done: true, .. }
            ));
            assert_eq!(last.value, Value::Number(2.0));
        }
    }
}

/// Pattern nesting consumes metered host storage. All native symbol paths
/// fit on the same small stack even with nested assertions and captures.
#[test]
fn constrained_native_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut f = Fixture::new();
            let source = format!("{}(?<c>x){}x", "(?=".repeat(1200), ")".repeat(1200));
            let id = f.pattern(&source, "dg");
            let input = Value::String(f.string("!x"));
            assert_eq!(
                f.call(id, RegExpMethod::Search, input).unwrap(),
                BuiltinStep::Return(Value::Number(1.0))
            );
            let all = object(f.call(id, RegExpMethod::Match, input).unwrap());
            assert_eq!(f.get(all, "length"), Value::Number(1.0));
            let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
            for done in [false, true] {
                let result = object(f.call(iter, RegExpMethod::Next, Value::Undefined).unwrap());
                assert_eq!(f.get(result, "done"), Value::Boolean(done));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The clone and its diagnostic need not coexist. With exactly 34 units
/// available, seven new flag units and the 28-unit error cannot both fit.
#[test]
fn failed_clone_at_capacity() {
    for stored in [false, true] {
        let mut f = Fixture::new();
        let id = f.pattern(r"\1", "dgimsy");
        f.property(id, "unicode", Descriptor::data(Value::Boolean(true)));
        let input = Value::String(f.string(""));
        if stored {
            f.string("dgimsuy");
        }
        ready(f.heap.collect(&Local, &mut f.budget)).unwrap();
        ready(f.heap.reserve(&Local, &mut f.budget, 6, 0)).unwrap();
        let before = f.budget.used(Resource::MemoryBytes);
        ready(f.heap.reserve(&Local, &mut f.budget, 0, 34)).unwrap();
        let spare = (f.budget.used(Resource::MemoryBytes) - before) / size_of::<u16>();
        f.string(&"x".repeat(spare - 34));

        let step = f.call(id, RegExpMethod::MatchAll, input).unwrap();
        jillclimb_heap_test_host::assert_intrinsic_error(&f.heap, step, ErrorKind::Syntax);
        let flags = f
            .heap
            .find(&Local, &mut f.budget, &b"dgimsuy".map(u16::from))
            .unwrap();
        assert_eq!(flags.is_some(), stored);
    }
}

/// Failed index conversion discards the fresh matcher and even a newly
/// interned canonical flags spelling, so retry has no hidden object state.
#[test]
fn iterator_creation_rollback() {
    let mut f = Fixture::new();
    let id = f.pattern("aa", "ymsidvg");
    let input = Value::String(f.string("aa"));
    let bad = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    f.last(id, bad, true);
    let count = f.heap.slot_count().unwrap();
    for _ in 0..2 {
        assert_eq!(
            f.call(id, RegExpMethod::MatchAll, input).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(f.heap.slot_count().unwrap(), count);
        assert_eq!(f.get(id, "lastIndex"), bad);
    }
    f.last(id, Value::Number(0.0), true);
    let iter = object(f.call(id, RegExpMethod::MatchAll, input).unwrap());
    let step = object(f.call(iter, RegExpMethod::Next, input).unwrap());
    assert_eq!(f.get(step, "done"), Value::Boolean(false));
}

/// Search, a global miss and a rejected iterator must keep the primitive
/// subject and the reordered flags out of the heap. Retry stores one input.
#[test]
fn primitive_subject_lifetime() {
    let mut f = Fixture::new();
    let id = f.pattern("n", "ymsidgv");
    let count = f.heap.slot_count().unwrap();
    let subject = Value::Number(373_787.0);
    assert_eq!(
        f.call(id, RegExpMethod::Search, subject).unwrap(),
        BuiltinStep::Return(Value::Number(-1.0))
    );
    assert_eq!(
        f.call(id, RegExpMethod::Match, subject).unwrap(),
        BuiltinStep::Return(Value::Null)
    );
    assert_eq!(count, f.heap.slot_count().unwrap());
    let bad = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    f.last(id, bad, true);
    assert_eq!(
        f.call(id, RegExpMethod::MatchAll, subject).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(count, f.heap.slot_count().unwrap());
    f.last(id, Value::Number(0.0), true);
    let iter = object(f.call(id, RegExpMethod::MatchAll, subject).unwrap());
    let ObjectKind::RegExpStringIterator { input, .. } = f.heap.kind(iter).unwrap() else {
        panic!()
    };
    assert_eq!(f.heap.string(input).unwrap(), b"373787".map(u16::from));
}

/// A non-global miss leaves an inline subject private. On a hit the same
/// spelling belongs to the full input property of the capture array.
#[test]
fn single_subject_lifetime() {
    let mut f = Fixture::new();
    let id = f.pattern("73", "d");
    let count = f.heap.slot_count().unwrap();
    assert_eq!(
        f.call(id, RegExpMethod::Match, Value::Number(3_701.0))
            .unwrap(),
        BuiltinStep::Return(Value::Null)
    );
    assert_eq!(count, f.heap.slot_count().unwrap());
    let hit = object(
        f.call(id, RegExpMethod::Match, Value::Number(37_301.0))
            .unwrap(),
    );
    assert_eq!(f.get(hit, "input"), Value::String(f.string("37301")));
    assert_eq!(f.get(hit, "0"), Value::String(f.string("73")));
    assert_eq!(f.get(hit, "index"), Value::Number(1.0));
}
