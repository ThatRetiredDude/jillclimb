#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Policy, Resource};
use property::{Descriptor, Kind};
use regexp_instance::{create, read};
use value::{ObjectId, PropertyKey, StringId, Value};

struct Fixture {
    heap: Heap<Local>,
    budget: Budget,
}

impl Fixture {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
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
        let future = regexp_symbols::call(&Local, &mut self.budget, &mut self.heap, method, call);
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
    policy.set(Resource::Fuel, policy::Limit::Finite(10000));
    f.budget = Budget::new(&policy);
    assert!(matches!(
        f.call(id, RegExpMethod::Match, text),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(f.budget.used(Resource::MemoryBytes), 0);
    assert_eq!(f.budget.used(Resource::HostOperations), 0);
    f.budget = Budget::new(&Policy::permissive());
    assert_eq!(f.get(id, "lastIndex"), Value::Number(12.0));
}
