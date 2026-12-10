//! Drive the iterator continuations and observe each guest call.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_iterator_record::{Await, Closing, Progress, Protocol, Record, Resume, Strings};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Test {
    heap: Heap<Local>,
    budget: Budget,
    iterator: PropertyKey,
}

impl Test {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        ready(heap.reserve(
            &Local,
            &mut budget,
            Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 32,
            64,
        ))
        .unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let sym = heap.create_symbol(&Local, &mut budget, None).unwrap();
        heap.install_symbol(WellKnownSymbol::Iterator, sym).unwrap();
        Self {
            heap,
            budget,
            iterator: PropertyKey::Symbol(sym),
        }
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn callable(&mut self) -> ObjectId {
        self.heap
            .create_object(
                &Local,
                &mut self.budget,
                ObjectKind::Builtin(Builtin::Object(ObjectMethod::ToString)),
                None,
            )
            .unwrap()
    }

    fn key(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn getter(&mut self, object: ObjectId, key: PropertyKey) -> ObjectId {
        let get = self.callable();
        let desc = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(get),
                set: None,
            },
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, desc.into())
                .unwrap()
        );
        get
    }

    fn resume(&mut self, r: Resume, result: Result<Value, Value>) -> Progress {
        r.resume(&Local, &mut self.budget, &self.heap, result)
            .unwrap()
    }
}

fn call(progress: Progress, expected: ObjectId, this: Value) -> Resume {
    let Progress::Step(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }) = progress
    else {
        panic!("{progress:?}")
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, this);
    assert!(args.as_ref().is_empty());
    resume
}

fn complete(progress: Progress, expected: BuiltinStep) {
    let Progress::Step(CallStep::Complete(actual)) = progress else {
        panic!("{progress:?}")
    };
    assert_eq!(actual, expected);
}

/// Lookup can box a primitive. Getter and iterator method receive the
/// original primitive, next is cached, and a true done skips value.
#[test]
fn getter_order_and_receivers() {
    let mut t = Test::new();
    let proto = t.object();
    t.heap
        .install_intrinsic(Intrinsic::BooleanPrototype, proto)
        .unwrap();
    let getter = t.getter(proto, t.iterator);
    let method = t.callable();
    let iterator = t.object();
    let next_key = t.key("next");
    let next_getter = t.getter(iterator, next_key);
    let next = t.callable();
    let result = t.object();
    let done_key = t.key("done");
    let done = t.getter(result, done_key);
    let value_key = t.key("value");
    let value = t.getter(result, value_key);
    let source = Value::Boolean(false);

    let first = ready(Record::open(&Local, &mut t.budget, &mut t.heap, source)).unwrap();
    let r = call(first, getter, source);
    let r = call(t.resume(r, Ok(Value::Object(method))), method, source);
    let r = call(
        t.resume(r, Ok(Value::Object(iterator))),
        next_getter,
        Value::Object(iterator),
    );
    let Progress::Opened(record) = t.resume(r, Ok(Value::Object(next))) else {
        panic!()
    };
    assert!(
        t.heap
            .delete(&Local, &mut t.budget, iterator, next_key)
            .unwrap()
    );
    for finished in [false, true] {
        let r = call(
            record.step(&Local, &mut t.budget, &t.heap).unwrap(),
            next,
            Value::Object(iterator),
        );
        assert!(matches!(r.parked(), Some(Await::Next)));
        let r = call(
            t.resume(r, Ok(Value::Object(result))),
            done,
            Value::Object(result),
        );
        assert!(!r.awaits_result());
        assert!(r.parked().is_none());
        let progress = t.resume(r, Ok(Value::Boolean(finished)));
        if finished {
            assert!(matches!(progress, Progress::Done));
        } else {
            let r = call(progress, value, Value::Object(result));
            assert!(r.parked().is_none());
            assert!(matches!(
                t.resume(r, Ok(Value::Undefined)),
                Progress::Value(Value::Undefined)
            ));
        }
    }
}

/// An existing throw has precedence over errors from return lookup or
/// invocation. Normal close rejects non-callable methods and non-object results.
#[test]
fn close_precedence() {
    let mut t = Test::new();
    let iterator = t.object();
    let Progress::Opened(record) =
        Record::direct(&Local, &mut t.budget, &t.heap, iterator).unwrap()
    else {
        panic!()
    };
    let type_error = BuiltinStep::Error(ErrorKind::Type);
    complete(
        record.step(&Local, &mut t.budget, &t.heap).unwrap(),
        type_error,
    );
    let key = t.key("return");
    let getter = t.getter(iterator, key);
    let method = t.callable();
    let object = Value::Object(iterator);
    for original in [
        BuiltinStep::Return(Value::Boolean(false)),
        BuiltinStep::Throw(Value::Null),
        type_error,
    ] {
        let preserve = |failure| {
            if matches!(original, BuiltinStep::Return(_)) {
                failure
            } else {
                original
            }
        };
        let r = call(
            record
                .close(&Local, &mut t.budget, &t.heap, original)
                .unwrap(),
            getter,
            object,
        );
        assert!(!r.awaits_result());
        assert!(r.parked().is_none());
        complete(t.resume(r, Ok(Value::Null)), original);
        complete(
            t.resume(r, Err(Value::Undefined)),
            preserve(BuiltinStep::Throw(Value::Undefined)),
        );
        complete(t.resume(r, Ok(Value::Boolean(false))), preserve(type_error));
        let r = call(t.resume(r, Ok(Value::Object(method))), method, object);
        assert!(r.awaits_result());
        let parked = r.parked().unwrap();
        assert!(matches!(parked, Await::Close(saved) if saved == original));
        complete(t.resume(parked.resume(), Ok(object)), original);
        complete(t.resume(r, Ok(object)), original);
        complete(t.resume(r, Ok(Value::Undefined)), preserve(type_error));
        complete(
            t.resume(r, Err(Value::Boolean(true))),
            preserve(BuiltinStep::Throw(Value::Boolean(true))),
        );
    }
}

/// A close getter and the method it returns each need one unit of fuel.
/// A pending guest throw cannot mask either exhaustion or a bad handle.
#[test]
fn close_resume_boundaries() {
    let mut t = Test::new();
    let iterator = t.object();
    let key = t.key("return");
    let getter = t.getter(iterator, key);
    let method = t.callable();
    let original = BuiltinStep::Throw(Value::Null);
    let first = Closing::begin(&Local, &mut t.budget, &t.heap, iterator, original).unwrap();
    let CallStep::Call { callee, resume, .. } = first else {
        panic!("{first:?}")
    };
    assert_eq!(callee, getter);
    let bad = Value::Object(ObjectId::new(u32::MAX));
    assert!(matches!(
        resume.resume(&Local, &mut t.budget, &t.heap, Ok(bad)),
        Err(Fault::InvalidState)
    ));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            resume.resume(&Local, &mut budget, &t.heap, Err(Value::Undefined)),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        policy.set(Resource::Fuel, Limit::Finite(1));
        let mut budget = Budget::new(&policy);
        let step = resume
            .resume(&Local, &mut budget, &t.heap, Ok(Value::Object(method)))
            .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, method);
        assert_eq!(receiver, Value::Object(iterator));
        assert!(args.as_ref().is_empty());
        assert!(matches!(
            resume.resume(&Local, &mut budget, &t.heap, Err(Value::Undefined)),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        let mut budget = Budget::new(&policy);
        let step = resume
            .resume(&Local, &mut budget, &t.heap, Err(Value::Undefined))
            .unwrap();
        assert!(matches!(step, CallStep::Complete(value) if value == original));
        assert_eq!(budget.used(Resource::Fuel), 1);
    }
}

/// A getter may throw and a method may return a non-object. Running out
/// of fuel when resuming either call bypasses guest exception handling.
#[test]
fn invalid_result_and_exhaustion() {
    let mut t = Test::new();
    let source = t.object();
    let getter = t.getter(source, t.iterator);
    let method = t.callable();
    let receiver = Value::Object(source);
    let first = ready(Record::open(&Local, &mut t.budget, &mut t.heap, receiver)).unwrap();
    let r = call(first, getter, receiver);
    complete(
        t.resume(r, Err(Value::Null)),
        BuiltinStep::Throw(Value::Null),
    );
    let r = call(t.resume(r, Ok(Value::Object(method))), method, receiver);
    complete(
        t.resume(r, Ok(Value::Null)),
        BuiltinStep::Error(ErrorKind::Type),
    );
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        r.resume(&Local, &mut budget, &t.heap, Err(Value::Null)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Primitive @@iterator lookup may box the receiver temporarily,
/// but must release that wrapper even on exhaustion.
#[test]
fn wrapper_cleanup() {
    for fuel in 0..10 {
        let mut t = Test::new();
        let prototype = t.object();
        t.heap
            .install_intrinsic(Intrinsic::BooleanPrototype, prototype)
            .unwrap();
        let expected = t
            .heap
            .batch()
            .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let result = ready(Record::open(
            &Local,
            &mut budget,
            &mut t.heap,
            Value::Boolean(true),
        ));
        assert!(
            matches!(t.heap.kind(expected), Err(Fault::InvalidState)),
            "hidden wrapper at fuel={fuel} result={result:?}"
        );
    }
}

/// Missing names cannot mask a malformed iterator handle.
#[test]
fn bad_iterator() {
    let mut t = Test::new();
    assert!(matches!(
        Record::direct(&Local, &mut t.budget, &t.heap, ObjectId::new(u32::MAX)),
        Err(Fault::InvalidState)
    ));
    let record = Record::captured(ObjectId::new(u32::MAX), None);
    assert!(matches!(
        record.step(&Local, &mut t.budget, &t.heap),
        Err(Fault::InvalidState)
    ));
}

/// A bare heap without an interned return key can conclude ordinary
/// absence. An intercepted lookup must not silently skip a proxy trap.
#[test]
fn missing_key_cannot_hide_interception() {
    let mut t = Test::new();
    let target = t.object();
    let handler = t.object();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots { target, handler }),
    };
    let proxy = t
        .heap
        .create_object(&Local, &mut t.budget, kind, None)
        .unwrap();
    let original = BuiltinStep::Throw(Value::Null);
    let step = Closing::begin(&Local, &mut t.budget, &t.heap, target, original).unwrap();
    assert!(matches!(step, CallStep::Complete(actual) if actual == original));
    assert!(matches!(
        Closing::begin(&Local, &mut t.budget, &t.heap, proxy, original),
        Err(Fault::InvalidState)
    ));
}

/// Flattening a bare iterator still observes the symbol getter before
/// next. An absent method falls back to the original receiver.
#[test]
fn flatten_bare_iterator() {
    let mut t = Test::new();
    let object = t.object();
    let receiver = Value::Object(object);
    let getter = t.getter(object, t.iterator);
    let key = t.key("next");
    let next = t.getter(object, key);
    let first = ready(Record::flattenable(
        &Local,
        &mut t.budget,
        &mut t.heap,
        receiver,
        Strings::Reject,
    ))
    .unwrap();
    let r = call(first, getter, receiver);
    for missing in [Value::Null, Value::Undefined] {
        let opened = call(t.resume(r, Ok(missing)), next, receiver);
        let Progress::Opened(record) = t.resume(opened, Ok(Value::Object(object))) else {
            panic!()
        };
        assert_eq!(record.iterator(), object);
        assert_eq!(record.next_method(), Some(object));
        complete(
            record.step(&Local, &mut t.budget, &t.heap).unwrap(),
            BuiltinStep::Error(ErrorKind::Type),
        );
    }
    complete(t.resume(r, Err(receiver)), BuiltinStep::Throw(receiver));
    complete(
        t.resume(r, Ok(Value::Boolean(false))),
        BuiltinStep::Error(ErrorKind::Type),
    );
}

/// Only permitted strings reach a primitive's iterator getter. Without
/// a method, even a permitted string cannot serve as a bare iterator.
#[test]
fn flatten_string_policy() {
    let mut t = Test::new();
    let proto = t.object();
    t.heap
        .install_intrinsic(Intrinsic::StringPrototype, proto)
        .unwrap();
    let text = Value::String(t.heap.intern_str(&Local, &mut t.budget, "s").unwrap());
    let getter = t.getter(proto, t.iterator);
    let type_error = BuiltinStep::Error(ErrorKind::Type);
    for (value, mode) in [
        (text, Strings::Reject),
        (Value::Number(7.0), Strings::Iterate),
    ] {
        complete(
            ready(Record::flattenable(
                &Local,
                &mut t.budget,
                &mut t.heap,
                value,
                mode,
            ))
            .unwrap(),
            type_error,
        );
    }
    let progress = ready(Record::flattenable(
        &Local,
        &mut t.budget,
        &mut t.heap,
        text,
        Strings::Iterate,
    ))
    .unwrap();
    let r = call(progress, getter, text);
    complete(t.resume(r, Ok(Value::Null)), type_error);
    let method = t.callable();
    let invoked = call(t.resume(r, Ok(Value::Object(method))), method, text);
    complete(t.resume(invoked, Ok(text)), type_error);
}

/// `IteratorStep` skips the value getter even for a live result.
#[test]
fn skip_value() {
    let mut t = Test::new();
    let object = t.object();
    let next = t.callable();
    let record = Record::captured(object, Some(next));
    let output = t.object();
    let key = t.key("value");
    t.getter(output, key);
    let step = record.step_result(&Local, &mut t.budget, &t.heap).unwrap();
    let r = call(step, next, Value::Object(object));
    let result = Value::Object(output);
    assert!(matches!(t.resume(r, Ok(result)), Progress::Value(v) if v == result));
    let done = t.key("done");
    let getter = t.getter(output, done);
    let g = call(t.resume(r, Ok(result)), getter, result);
    assert!(matches!(t.resume(g, Ok(Value::Null)), Progress::Value(v) if v == result));
    assert!(matches!(
        t.resume(g, Ok(Value::Boolean(true))),
        Progress::Done
    ));
    complete(t.resume(g, Err(result)), BuiltinStep::Throw(result));
}

/// Exhaustion at any point in preparing a diagnostic leaves the
/// intrinsic and live slots untouched, without refunding spent fuel.
#[test]
fn diagnostic_publication_is_atomic() {
    let report = |policy: &Policy| {
        let mut t = Test::with_policy(policy);
        let proto = t.object();
        t.heap
            .install_intrinsic(Intrinsic::TypeErrorPrototype, proto)
            .unwrap();
        let checked = Protocol::Flattenable
            .check(&Local, &mut t.budget, &t.heap, Value::Number(-12.5))
            .unwrap();
        let slots = t.heap.slot_count().unwrap();
        let start = t.budget.used(Resource::Fuel);
        let step = ready(checked.report(&Local, &mut t.budget, &mut t.heap));
        let end = t.budget.used(Resource::Fuel);
        assert_eq!(
            t.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap(),
            proto
        );
        match step {
            Ok(Progress::Step(CallStep::Complete(BuiltinStep::Throw(Value::Object(error))))) => {
                assert_eq!(t.heap.prototype(error).unwrap(), Some(proto));
                assert!(t.heap.slot_count().unwrap() > slots);
                (true, start, end)
            }
            Err(Fault::Exhausted(Resource::Fuel)) => {
                assert_eq!(t.heap.slot_count().unwrap(), slots);
                assert_eq!(
                    t.budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                );
                (false, start, end)
            }
            other => panic!("unexpected diagnostic status {other:?}"),
        }
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (published, start, end) = report(&policy);
        assert!(published && end > start);
        let mut previous = start;
        for fuel in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let (published, before, used) = report(&policy);
            assert_eq!((published, before), (fuel == end, start));
            // A multi-unit charge fails without spending a partial unit.
            assert!((previous..=fuel).contains(&used));
            previous = used;
        }
        assert_eq!(previous, end);
    }
}
