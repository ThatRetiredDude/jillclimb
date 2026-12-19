//! Invoke built-ins in initialized realms and drive each guest continuation.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_access::Get;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_collection::Collections;
use jillclimb_collection_builtin::{Resume, begin, resume};
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, CollectionMethod as Method, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Test {
    heap: OwnedHeap<Local>,
    tables: Collections<Local>,
    budget: OwnedBudget,
}

impl Test {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self {
            heap,
            tables: Collections::<Local>::new(),
            budget,
        }
    }

    fn begin(&mut self, method: Method, call: Call<'_>) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.tables,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(&mut self, r: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.tables,
            r,
            result,
        ))
        .unwrap()
    }

    fn construct(&mut self, method: Method, target: Intrinsic) -> Value {
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(self.heap.intrinsic(target).unwrap()),
            args: &[],
        };
        returned(self.begin(method, call))
    }

    fn invoke(&mut self, method: Method, this: Value, args: &[Value]) -> Value {
        returned(self.begin(method, call(this, args)))
    }

    fn rejects(&mut self, method: Method, call: Call<'_>, expected: &str) {
        let BuiltinStep::Throw(error) = outcome(self.begin(method, call)) else {
            panic!("{method:?} must throw an intrinsic TypeError")
        };
        assert_eq!(self.heap.kind(object(error)).unwrap(), ObjectKind::Error);
        assert_eq!(
            self.heap.prototype(object(error)).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
        );
        let Value::String(message) = self.property(error, "message") else {
            panic!("missing message")
        };
        assert_eq!(
            self.heap.string(message).unwrap(),
            expected.encode_utf16().collect::<Vec<_>>()
        );
    }

    fn property(&mut self, source: Value, name: &str) -> Value {
        let units = name.encode_utf16().collect::<Vec<_>>();
        let Get::Value(value) =
            jillclimb_access::named(&Local, &mut self.budget, &self.heap, object(source), &units)
                .unwrap()
        else {
            panic!()
        };
        value
    }

    fn key(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn define(&mut self, target: ObjectId, key: PropertyKey, desc: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, target, key, desc.into())
                .unwrap()
        );
    }

    fn data(&mut self, target: ObjectId, name: &str, value: Value) {
        let key = self.key(name);
        self.define(target, key, Descriptor::data(value));
    }

    fn getter(&mut self, target: ObjectId, name: &str, get: ObjectId) {
        let key = self.key(name);
        self.define(
            target,
            key,
            Descriptor {
                kind: Kind::Accessor {
                    get: Some(get),
                    set: None,
                },
                configurable: true,
                enumerable: false,
            },
        );
    }
}

fn object(value: Value) -> ObjectId {
    let Value::Object(id) = value else {
        panic!("{value:?}")
    };
    id
}

fn call(receiver: Value, args: &[Value]) -> Call<'_> {
    Call {
        receiver,
        args,
        new_target: None,
    }
}

fn returned(step: CallStep<Resume>) -> Value {
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        panic!("{step:?}")
    };
    value
}

fn outcome(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

fn requested(step: CallStep<Resume>, expected: ObjectId, this: Value, values: &[Value]) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, expected);
    assert!(receiver.same_value(this));
    assert_eq!(args.as_ref().len(), values.len());
    for (arg, value) in args.as_ref().iter().zip(values) {
        assert!(arg.same_value(*value));
    }
    resume
}

/// The internal brand is independent of the prototype. Map iterator
/// entries are fresh arrays and retain signed zero in the value position.
#[test]
fn basic_map_and_entries() {
    let mut t = Test::new();
    t.rejects(
        Method::Map,
        call(Value::Null, &[]),
        "construct Map with 'new'",
    );
    let map = t.construct(Method::Map, Intrinsic::Map);
    assert!(
        t.heap
            .set_prototype(&Local, &mut t.budget, object(map), None)
            .unwrap()
    );
    t.rejects(Method::SetSize, call(map, &[]), "expected a Set receiver");
    assert_eq!(
        t.invoke(
            Method::MapSet,
            map,
            &[Value::Number(-0.0), Value::Number(-0.0)]
        ),
        map
    );
    assert_eq!(t.invoke(Method::MapSize, map, &[]), Value::Number(1.0));
    let cursor = t.invoke(Method::MapEntries, map, &[]);
    t.rejects(
        Method::SetNext,
        call(cursor, &[]),
        "incompatible collection iterator receiver",
    );
    let result = t.invoke(Method::MapNext, cursor, &[]);
    assert_eq!(t.property(result, "done"), Value::Boolean(false));
    let pair = t.property(result, "value");
    assert!(t.property(pair, "0").same_value(Value::Number(0.0)));
    assert!(t.property(pair, "1").same_value(Value::Number(-0.0)));
    assert_eq!(t.property(pair, "length"), Value::Number(2.0));
    for _ in 0..2 {
        let result = t.invoke(Method::MapNext, cursor, &[]);
        assert_eq!(t.property(result, "done"), Value::Boolean(true));
        assert_eq!(t.property(result, "value"), Value::Undefined);
        t.invoke(Method::MapSet, map, &[Value::Null]);
    }
}

/// A mismatched table owner and exhaustion during diagnostic creation
/// are terminal faults. Neither publishes a partial error or changes the map.
#[test]
fn rejected_receiver_and_diagnostic_faults() {
    let setup = |policy: &Policy| {
        let mut t = Test::with_policy(policy);
        let map = t.construct(Method::Map, Intrinsic::Map);
        t.invoke(Method::MapSet, map, &[map, Value::Null]);
        t.rejects(
            Method::MapClear,
            Call {
                new_target: Some(object(map)),
                ..call(map, &[])
            },
            "collection method is not a constructor",
        );
        (t, map)
    };
    let (mut t, map) = setup(&Policy::default());
    let start = t.budget.used(Resource::Fuel);
    // A different store can issue the same table index for a different owner.
    let mut other = Test::new();
    ready(other.heap.reserve(&Local, &mut other.budget, 1, 0)).unwrap();
    other
        .heap
        .create_object(&Local, &mut other.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let foreign = other.construct(Method::Map, Intrinsic::Map);
    assert_ne!(object(map), object(foreign));
    assert_eq!(
        t.heap.kind(object(map)).unwrap(),
        other.heap.kind(object(foreign)).unwrap()
    );
    let before = t.heap.slot_count().unwrap();
    assert!(matches!(
        ready(begin(
            &Local,
            &mut t.budget,
            &mut t.heap,
            &mut other.tables,
            Method::MapClear,
            call(map, &[])
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.heap.slot_count().unwrap(), before);
    let mut policy = Policy::permissive();
    for fuel in [0, 1, 2, 10] {
        policy.set(Resource::Fuel, Limit::Finite(start + fuel));
        let (mut t, map) = setup(&policy);
        assert_eq!(t.budget.used(Resource::Fuel), start);
        assert!(matches!(
            ready(begin(
                &Local,
                &mut t.budget,
                &mut t.heap,
                &mut t.tables,
                Method::MapGetOrInsertComputed,
                call(map, &[map])
            )),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert_eq!(t.heap.slot_count().unwrap(), before);
        let ObjectKind::Collection(id) = t.heap.kind(object(map)).unwrap() else {
            panic!()
        };
        let mut observer = Budget::new(&Policy::permissive());
        assert_eq!(
            t.tables.get(&Local, &mut observer, id, map).unwrap(),
            Some(Value::Null)
        );
    }
    assert_eq!(t.invoke(Method::MapGet, map, &[map]), Value::Null);
}

/// Unique and well-known symbols are weakly holdable. Registered symbols
/// and other primitives are absent for queries and rejected for writes.
#[test]
fn weak_keys() {
    let mut t = Test::new();
    let map = t.construct(Method::WeakMap, Intrinsic::WeakMap);
    let set = t.construct(Method::WeakSet, Intrinsic::WeakSet);
    let unique = t.heap.create_symbol(&Local, &mut t.budget, None).unwrap();
    let registered_name = t
        .heap
        .intern_str(&Local, &mut t.budget, "registry")
        .unwrap();
    let registered = t
        .heap
        .registered_symbol(&Local, &mut t.budget, registered_name)
        .unwrap();
    let known = t.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    for key in [map, set, Value::Symbol(unique), Value::Symbol(known)] {
        assert_eq!(t.invoke(Method::WeakMapSet, map, &[key, set]), map);
        assert_eq!(t.invoke(Method::WeakMapGet, map, &[key]), set);
        assert_eq!(t.invoke(Method::WeakSetAdd, set, &[key]), set);
        assert_eq!(
            t.invoke(Method::WeakSetHas, set, &[key]),
            Value::Boolean(true)
        );
    }
    for key in [
        Value::Symbol(registered),
        Value::Number(f64::NAN),
        Value::Undefined,
        Value::Null,
    ] {
        let detail = "weak collections require an object or an unregistered symbol";
        t.rejects(Method::WeakMapGetOrInsert, call(map, &[key]), detail);
        t.rejects(Method::WeakSetAdd, call(set, &[key]), detail);
        assert_eq!(t.invoke(Method::WeakMapGet, map, &[key]), Value::Undefined);
        assert_eq!(
            t.invoke(Method::WeakSetHas, set, &[key]),
            Value::Boolean(false)
        );
        assert_eq!(
            t.invoke(Method::WeakMapDelete, map, &[key]),
            Value::Boolean(false)
        );
    }
}

/// Computed insertion validates even on a hit. Callback-side insertion
/// keeps its place while the callback's return value replaces its value.
#[test]
fn callback_mutation() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let args = [Value::Number(-0.0), Value::Object(callback)];
    let c = call(map, &args);
    let r = requested(
        t.begin(Method::MapGetOrInsertComputed, c),
        callback,
        Value::Undefined,
        &[Value::Number(0.0)],
    );
    t.invoke(Method::MapSet, map, &[args[0], Value::Undefined]);
    t.invoke(Method::MapSet, map, &[Value::Null, map]);
    assert_eq!(
        returned(t.resume(r, Ok(Value::Boolean(true)))),
        Value::Boolean(true)
    );
    assert_eq!(t.invoke(Method::MapSize, map, &[]), Value::Number(2.0));
    t.rejects(
        Method::MapGetOrInsertComputed,
        call(map, &args[..1]),
        "Map.prototype.getOrInsertComputed: callback must be a function",
    );
    let each_args = [Value::Object(callback), Value::Null];
    let c = call(map, &each_args);
    let r = requested(
        t.begin(Method::MapForEach, c),
        callback,
        Value::Null,
        &[Value::Boolean(true), Value::Number(0.0), map],
    );
    t.invoke(Method::MapClear, map, &[]);
    t.invoke(Method::MapSet, map, &[Value::Undefined, map]);
    let r = requested(
        t.resume(r, Ok(Value::Null)),
        callback,
        Value::Null,
        &[map, Value::Undefined, map],
    );
    assert_eq!(
        outcome(t.resume(r, Err(Value::Number(42.0)))),
        BuiltinStep::Throw(Value::Number(42.0))
    );
}

/// Map reads an entry's two getters in order. A failing second getter
/// closes the iterator, retaining the original throw if return also throws.
#[test]
fn constructor_close() {
    let mut t = Test::new();
    let iterable = t.object();
    let iterator = t.object();
    let entry = t.object();
    let result = t.object();
    let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let key = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    t.define(iterable, key, Descriptor::data(Value::Object(callback)));
    t.data(iterator, "next", Value::Object(callback));
    t.data(iterator, "return", Value::Object(callback));
    t.data(result, "value", Value::Object(entry));
    t.getter(entry, "0", callback);
    t.getter(entry, "1", callback);
    let args = [Value::Object(iterable)];
    let c = Call {
        receiver: Value::Undefined,
        new_target: Some(t.heap.intrinsic(Intrinsic::Map).unwrap()),
        args: &args,
    };
    let r = requested(t.begin(Method::Map, c), callback, args[0], &[]);
    let r = requested(
        t.resume(r, Ok(Value::Object(iterator))),
        callback,
        Value::Object(iterator),
        &[],
    );
    let r = requested(
        t.resume(r, Ok(Value::Object(result))),
        callback,
        Value::Object(entry),
        &[],
    );
    let r = requested(
        t.resume(r, Ok(Value::Null)),
        callback,
        Value::Object(entry),
        &[],
    );
    let r = requested(
        t.resume(r, Err(Value::Null)),
        callback,
        Value::Object(iterator),
        &[],
    );
    assert_eq!(
        outcome(t.resume(r, Err(Value::Undefined))),
        BuiltinStep::Throw(Value::Null)
    );
}

/// An abrupt failure during result construction cannot consume the
/// iterator's position or publish any part of its result.
#[test]
fn failed_next() {
    let setup = |policy: &Policy| {
        let mut t = Test::with_policy(policy);
        let set = t.construct(Method::Set, Intrinsic::Set);
        t.invoke(Method::SetAdd, set, &[set]);
        let cursor = t.invoke(Method::SetEntries, set, &[]);
        let kind = t.heap.kind(object(cursor)).unwrap();
        let next = t
            .heap
            .batch()
            .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, None)
            .unwrap();
        (t, set, cursor, kind, next)
    };
    let (mut t, set, cursor, kind, next) = setup(&Policy::permissive());
    let start = t.budget.used(Resource::Fuel);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(10));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        ready(begin(
            &Local,
            &mut limited,
            &mut t.heap,
            &mut t.tables,
            Method::SetNext,
            call(cursor, &[])
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.heap.kind(object(cursor)).unwrap(), kind);
    assert!(matches!(t.heap.kind(next), Err(Fault::InvalidState)));
    let result = t.invoke(Method::SetNext, cursor, &[]);
    let pair = t.property(result, "value");
    assert_eq!(t.property(pair, "0"), set);
    assert_eq!(t.property(pair, "1"), set);
    // Exhaust the actual payer at the same cutoff after setup.
    policy.set(Resource::Fuel, Limit::Finite(start + 10));
    let (mut bounded, _, cursor, kind, next) = setup(&policy);
    assert_eq!(bounded.budget.used(Resource::Fuel), start);
    assert!(matches!(
        ready(begin(
            &Local,
            &mut bounded.budget,
            &mut bounded.heap,
            &mut bounded.tables,
            Method::SetNext,
            call(cursor, &[])
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(bounded.heap.kind(object(cursor)).unwrap(), kind);
    assert!(matches!(bounded.heap.kind(next), Err(Fault::InvalidState)));
}

fn set(t: &mut Test, values: &[u32]) -> Value {
    let source = t.construct(Method::Set, Intrinsic::Set);
    for &value in values {
        t.invoke(Method::SetAdd, source, &[Value::Number(f64::from(value))]);
    }
    source
}

fn members(t: &mut Test, source: Value) -> Vec<Value> {
    let cursor = t.invoke(Method::SetValues, source, &[]);
    let mut values = Vec::new();
    loop {
        let step = t.invoke(Method::SetNext, cursor, &[]);
        if t.property(step, "done") == Value::Boolean(true) {
            return values;
        }
        values.push(t.property(step, "value"));
    }
}

fn collection_calls(t: &mut Test, method: Method, original: Call<'_>) -> Value {
    let mut step = t.begin(method, original);
    while let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    {
        let ObjectKind::Builtin(Builtin::Collection(inner)) = t.heap.kind(callee).unwrap() else {
            panic!()
        };
        let result = t.invoke(inner, receiver, args.as_ref());
        step = t.resume(resume, Ok(result));
    }
    returned(step)
}

/// Both size-dependent branches call the original other methods. A Map is
/// set-like through keys and has, even though its iterator yields entries.
#[test]
fn set_algebra() {
    let mut t = Test::new();
    let a = set(&mut t, &[1, 2, 3]);
    let b = set(&mut t, &[3, 2, 4]);
    let small = t.construct(Method::Map, Intrinsic::Map);
    for n in [3.0, 2.0] {
        t.invoke(Method::MapSet, small, &[Value::Number(n)]);
    }
    for (method, other, expected) in [
        (Method::SetUnion, b, vec![1, 2, 3, 4]),
        (Method::SetSymmetricDifference, b, vec![1, 4]),
        (Method::SetDifference, b, vec![1]),
        (Method::SetDifference, small, vec![1]),
        (Method::SetIntersection, b, vec![2, 3]),
        (Method::SetIntersection, small, vec![3, 2]),
    ] {
        let result = collection_calls(&mut t, method, call(a, &[other]));
        assert_eq!(
            members(&mut t, result),
            expected
                .into_iter()
                .map(|n| Value::Number(f64::from(n)))
                .collect::<Vec<_>>()
        );
    }
    let none = set(&mut t, &[]);
    for (method, other, expected) in [
        (Method::SetIsSubsetOf, a, true),
        (Method::SetIsSubsetOf, b, false),
        (Method::SetIsSubsetOf, none, false),
        (Method::SetIsSupersetOf, small, true),
        (Method::SetIsSupersetOf, b, false),
        (Method::SetIsDisjointFrom, small, false),
        (Method::SetIsDisjointFrom, b, false),
        (Method::SetIsDisjointFrom, none, true),
    ] {
        assert_eq!(
            collection_calls(&mut t, method, call(a, &[other])),
            Value::Boolean(expected)
        );
    }
    assert_eq!(t.invoke(Method::SetSize, a, &[]), Value::Number(3.0));
}

/// Size coercion precedes has and keys access. Both methods must be
/// callable even when the size comparison alone decides the result.
#[test]
fn set_record_order() {
    let mut t = Test::new();
    let a = set(&mut t, &[1]);
    let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let other = t.object();
    let size = t.object();
    let to_primitive =
        PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    t.define(
        size,
        to_primitive,
        Descriptor::data(Value::Object(callback)),
    );
    t.getter(other, "size", callback);
    t.getter(other, "has", callback);
    t.getter(other, "keys", callback);
    let args = [Value::Object(other)];
    assert_eq!(
        outcome(t.begin(Method::SetIsSubsetOf, call(a, &[]))),
        TYPE_ERROR
    );
    let c = call(a, &args);
    let r = requested(t.begin(Method::SetIsSubsetOf, c), callback, args[0], &[]);
    let hint = Value::String(t.heap.intern_str(&Local, &mut t.budget, "number").unwrap());
    let r = requested(
        t.resume(r, Ok(Value::Object(size))),
        callback,
        Value::Object(size),
        &[hint],
    );
    assert_eq!(outcome(t.resume(r, Ok(Value::Undefined))), TYPE_ERROR);
    assert_eq!(
        outcome(t.resume(r, Ok(Value::Number(-1.0)))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let r = requested(t.resume(r, Ok(Value::Number(-0.9))), callback, args[0], &[]);
    assert_eq!(outcome(t.resume(r, Ok(Value::Null))), TYPE_ERROR);
    assert_eq!(outcome(t.resume(r, Ok(args[0]))), TYPE_ERROR);
    let r = requested(
        t.resume(r, Ok(Value::Object(callback))),
        callback,
        args[0],
        &[],
    );
    assert_eq!(outcome(t.resume(r, Ok(Value::Null))), TYPE_ERROR);
    assert_eq!(outcome(t.resume(r, Ok(args[0]))), TYPE_ERROR);
    assert_eq!(
        returned(t.resume(r, Ok(Value::Object(callback)))),
        Value::Boolean(false)
    );
}

/// The last `GetSetRecord` getter must finish before an iterator call is
/// admitted. A fuel stop there cannot create a copy or return a guest step.
#[test]
fn set_keys_admission() {
    check_fuel_admission(|policy| {
        let mut t = Test::with_policy(policy);
        let source = set(&mut t, &[1]);
        let other = t.object();
        let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
        t.data(other, "size", Value::Number(0.0));
        t.data(other, "has", Value::Object(f));
        t.getter(other, "keys", f);
        let args = [Value::Object(other)];
        let c = call(source, &args);
        let r = requested(t.begin(Method::SetUnion, c), f, args[0], &[]);
        let start = t.budget.used(Resource::Fuel);
        let memory = t.budget.used(Resource::MemoryBytes);
        let slots = t.heap.slot_count().unwrap();
        let result = ready(resume(
            &Local,
            &mut t.budget,
            &mut t.heap,
            &mut t.tables,
            r,
            Ok(Value::Object(f)),
        ));
        assert_eq!(t.heap.slot_count().unwrap(), slots);
        assert_eq!(t.budget.used(Resource::MemoryBytes), memory);
        let issued = match result {
            Ok(step) => {
                requested(step, f, args[0], &[]);
                true
            }
            Err(cause) => {
                assert!(matches!(cause, Fault::Exhausted(Resource::Fuel)));
                assert!(matches!(
                    t.budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
                false
            }
        };
        (start, t.budget.used(Resource::Fuel), issued)
    });
}

fn check_fuel_admission(attempt: impl Fn(&Policy) -> (usize, usize, bool)) {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (start, end, issued) = attempt(&policy);
        assert!(issued && start < end);
        for limit in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (before, spent, issued) = attempt(&policy);
            assert_eq!(before, start);
            assert!(spent <= limit);
            assert_eq!(issued, limit == end);
            if issued {
                assert_eq!(spent, end);
            }
        }
    }
}

/// Intersection checks membership after both result getters. Changes from
/// the value getter are visible, and the last done getter skips value entirely.
#[test]
fn intersection_result_getters() {
    let mut t = Test::new();
    let source = set(&mut t, &[1]);
    let other = t.object();
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let read = t.heap.intrinsic(Intrinsic::String).unwrap();
    t.data(other, "size", Value::Number(0.0));
    for name in ["has", "keys", "next"] {
        t.data(other, name, Value::Object(f));
    }
    let item = t.object();
    t.getter(item, "done", f);
    t.getter(item, "value", read);
    let item = Value::Object(item);
    let args = [Value::Object(other)];
    let c = call(source, &args);
    let keys = requested(t.begin(Method::SetIntersection, c), f, args[0], &[]);
    let mut step = t.resume(keys, Ok(args[0]));
    for (method, key) in [(Method::SetDelete, 1.0), (Method::SetAdd, 2.0)] {
        let next = requested(step, f, args[0], &[]);
        let done = requested(t.resume(next, Ok(item)), f, item, &[]);
        let value = requested(t.resume(done, Ok(Value::Boolean(false))), read, item, &[]);
        let entry = Value::Number(key);
        t.invoke(method, source, &[entry]);
        step = t.resume(value, Ok(entry));
    }
    let next = requested(step, f, args[0], &[]);
    let done = requested(t.resume(next, Ok(item)), f, item, &[]);
    let output = returned(t.resume(done, Ok(Value::Boolean(true))));
    assert_ne!(output, source);
    assert_eq!(members(&mut t, output), [Value::Number(2.0)]);
}

/// Difference copies before calling keys. Union and symmetricDifference
/// copy after the next getter. Mutations in next itself happen after copying.
#[test]
fn copy_timing() {
    let mut t = Test::new();
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let other = t.object();
    t.data(other, "size", Value::Number(0.0));
    t.data(other, "has", Value::Object(f));
    t.data(other, "keys", Value::Object(f));
    let cursor = t.object();
    t.getter(cursor, "next", f);
    let done = t.object();
    t.data(done, "done", Value::Boolean(true));
    for method in [
        Method::SetUnion,
        Method::SetDifference,
        Method::SetSymmetricDifference,
    ] {
        let source = set(&mut t, &[1]);
        let args = [Value::Object(other)];
        let c = call(source, &args);
        let r = requested(t.begin(method, c), f, args[0], &[]);
        t.invoke(Method::SetAdd, source, &[Value::Number(2.0)]);
        let r = requested(
            t.resume(r, Ok(Value::Object(cursor))),
            f,
            Value::Object(cursor),
            &[],
        );
        t.invoke(Method::SetAdd, source, &[Value::Number(3.0)]);
        let r = requested(
            t.resume(r, Ok(Value::Object(f))),
            f,
            Value::Object(cursor),
            &[],
        );
        t.invoke(Method::SetAdd, source, &[Value::Number(4.0)]);
        let result = returned(t.resume(r, Ok(Value::Object(done))));
        let expected = if method == Method::SetDifference {
            1.0
        } else {
            3.0
        };
        assert_eq!(
            t.invoke(Method::SetSize, result, &[]),
            Value::Number(expected)
        );
    }
}

/// A negative predicate result closes an active keys iterator with a
/// normal completion, so a bad return result or throw wins.
#[test]
fn predicate_close() {
    let mut t = Test::new();
    let source = set(&mut t, &[1, 2]);
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let other = t.object();
    t.data(other, "size", Value::Number(1.0));
    for name in ["has", "keys", "next", "return"] {
        t.data(other, name, Value::Object(f));
    }
    let item = t.object();
    t.data(item, "value", Value::Number(2.0));
    let args = [Value::Object(other)];
    let c = call(source, &args);
    let r = requested(t.begin(Method::SetIsDisjointFrom, c), f, args[0], &[]);
    let r = requested(t.resume(r, Ok(args[0])), f, args[0], &[]);
    let r = requested(t.resume(r, Ok(Value::Object(item))), f, args[0], &[]);
    assert_eq!(returned(t.resume(r, Ok(args[0]))), Value::Boolean(false));
    assert_eq!(
        outcome(t.resume(r, Err(Value::Null))),
        BuiltinStep::Throw(Value::Null)
    );
    assert_eq!(outcome(t.resume(r, Ok(Value::Null))), TYPE_ERROR);
}

/// Difference calls has over its copy. Intersection visits the live set
/// including an entry added by the first has call (ECMA-262 §24.2.4).
#[test]
fn has_mutation() {
    let mut t = Test::new();
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let other = t.object();
    t.data(other, "size", Value::Number(2.0));
    t.data(other, "has", Value::Object(f));
    t.data(other, "keys", Value::Object(f));
    for method in [Method::SetDifference, Method::SetIntersection] {
        let source = set(&mut t, &[1]);
        let args = [Value::Object(other)];
        let c = call(source, &args);
        let r = requested(t.begin(method, c), f, args[0], &[Value::Number(1.0)]);
        t.invoke(Method::SetAdd, source, &[Value::Number(2.0)]);
        let step = t.resume(r, Ok(Value::Boolean(false)));
        let (target, expected) = if method == Method::SetDifference {
            (returned(step), Value::Number(1.0))
        } else {
            let r = requested(step, f, args[0], &[Value::Number(2.0)]);
            (
                returned(t.resume(r, Ok(Value::Boolean(true)))),
                Value::Number(2.0),
            )
        };
        assert_eq!(members(&mut t, target), [expected]);
    }
}

/// Grouping preserves values and key identities, merges the two numeric
/// zeros, and bypasses both the receiver and an overridden Map adder.
#[test]
fn map_groups() {
    let mut t = Test::new();
    let items = t.object();
    let key = Value::Object(t.object());
    let start = t.heap.intrinsic(Intrinsic::Object).unwrap();
    let next = t.heap.intrinsic(Intrinsic::String).unwrap();
    let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let iter = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    t.define(items, iter, Descriptor::data(Value::Object(start)));
    t.data(items, "next", Value::Object(next));
    let proto = t.heap.intrinsic(Intrinsic::MapPrototype).unwrap();
    t.getter(proto, "set", callback);
    let items = Value::Object(items);
    let args = [items, Value::Object(callback)];
    let c = call(Value::Null, &args);
    let r = requested(t.begin(Method::MapGroupBy, c), start, items, &[]);
    let mut r = requested(t.resume(r, Ok(items)), next, items, &[]);
    let result = t.object();
    let keys = [Value::Number(-0.0), key, Value::Number(0.0), key];
    for (i, k) in (0..).zip(keys) {
        let value = Value::Number(f64::from(i));
        t.data(result, "value", value);
        r = requested(
            t.resume(r, Ok(Value::Object(result))),
            callback,
            Value::Undefined,
            &[value, value],
        );
        r = requested(t.resume(r, Ok(k)), next, items, &[]);
    }
    t.data(result, "done", Value::Boolean(true));
    let map = returned(t.resume(r, Ok(Value::Object(result))));
    assert_eq!(t.heap.prototype(object(map)).unwrap(), Some(proto));
    assert_eq!(t.invoke(Method::MapSize, map, &[]), Value::Number(2.0));
    for (k, first, last) in [(Value::Number(0.0), 0.0, 2.0), (key, 1.0, 3.0)] {
        let group = t.invoke(Method::MapGet, map, &[k]);
        assert_eq!(t.property(group, "length"), Value::Number(2.0));
        assert_eq!(t.property(group, "0"), Value::Number(first));
        assert_eq!(t.property(group, "1"), Value::Number(last));
    }
}

/// A bad callback rejects before iterator acquisition. Only a failing
/// consumer closes the iterator, retaining the original thrown value.
#[test]
fn map_group_failures() {
    let mut t = Test::new();
    let items = t.object();
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let iter = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    t.define(items, iter, Descriptor::data(Value::Object(f)));
    t.data(items, "next", Value::Object(f));
    t.data(items, "return", Value::Object(f));
    let items = Value::Object(items);
    let args = [items, Value::Object(f)];
    assert_eq!(
        outcome(t.begin(Method::MapGroupBy, call(items, &args[..1]))),
        TYPE_ERROR
    );
    let c = call(Value::Undefined, &args);
    let r = requested(t.begin(Method::MapGroupBy, c), f, items, &[]);
    let r = requested(t.resume(r, Ok(items)), f, items, &[]);
    assert_eq!(outcome(t.resume(r, Err(items))), BuiltinStep::Throw(items));
    let r = requested(
        t.resume(r, Ok(items)),
        f,
        Value::Undefined,
        &[Value::Undefined, Value::Number(0.0)],
    );
    let r = requested(t.resume(r, Err(items)), f, items, &[]);
    assert_eq!(
        outcome(t.resume(r, Err(Value::Null))),
        BuiltinStep::Throw(items)
    );
}

/// Creating the first group is atomic across the result array and its Map.
/// A fuel stop must discard the heap batch before the next guest request.
#[test]
fn first_group_admission() {
    check_fuel_admission(|policy| {
        let mut t = Test::with_policy(policy);
        let items = t.object();
        let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
        let iter = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        t.define(items, iter, Descriptor::data(Value::Object(f)));
        t.data(items, "next", Value::Object(f));
        t.data(items, "value", Value::Object(items));
        let items = Value::Object(items);
        let args = [items, Value::Object(f)];
        let c = call(Value::Undefined, &args);
        let r = requested(t.begin(Method::MapGroupBy, c), f, items, &[]);
        let r = requested(t.resume(r, Ok(items)), f, items, &[]);
        let r = requested(
            t.resume(r, Ok(items)),
            f,
            Value::Undefined,
            &[items, Value::Number(0.0)],
        );
        let before = t.heap.slot_count().unwrap();
        let start = t.budget.used(Resource::Fuel);
        let result = ready(resume(
            &Local,
            &mut t.budget,
            &mut t.heap,
            &mut t.tables,
            r,
            Ok(items),
        ));

        let issued = match result {
            Ok(step) => {
                requested(step, f, items, &[]);
                assert!(t.heap.slot_count().unwrap() > before);
                true
            }
            Err(cause) => {
                assert!(matches!(cause, Fault::Exhausted(Resource::Fuel)));
                assert!(matches!(
                    t.budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
                assert_eq!(t.heap.slot_count().unwrap(), before);
                false
            }
        };
        (start, t.budget.used(Resource::Fuel), issued)
    });
}

/// A valid target or cleanup at the same index is not the captured argument.
#[test]
fn weak_prototype_reply_keeps_argument() {
    use jillclimb_weak_builtin::Method as Weak;
    let mut budget = Budget::new(&Policy::default());
    let mut open = |intrinsic| {
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let handler = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let target = heap.intrinsic(intrinsic).unwrap();
        let proxy = heap
            .create_proxy(
                &Local,
                &mut budget,
                ProxyKind::Constructor,
                ProxySlots { target, handler },
            )
            .unwrap();
        (heap, proxy)
    };
    let (mut left, target) = open(Intrinsic::Object);
    let (mut right, peer) = open(Intrinsic::Number);
    assert_eq!(target, peer);
    let args = [Value::Object(target)];
    for method in [Weak::Reference, Weak::Registry] {
        let request = Call {
            new_target: Some(target),
            ..call(Value::Undefined, &args)
        };
        let step = ready(method.begin(&Local, &mut budget, &mut left, request)).unwrap();
        let CallStep::Call { resume, .. } = step else {
            panic!("{step:?}")
        };
        let count = right.slot_count().unwrap();
        let fuel = budget.used(Resource::Fuel);
        let memory = budget.used(Resource::MemoryBytes);
        let mut other = Budget::new(&Policy::default());
        assert!(matches!(
            ready(method.begin(&Local, &mut other, &mut left, request)),
            Err(Fault::InvalidState)
        ));
        for reply in [Ok(Value::Object(target)), Err(Value::Null)] {
            assert!(matches!(
                ready(resume.resume(&Local, &mut other, &mut left, reply)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(other.used(Resource::Fuel), 0);
            let invalid = ready(resume.resume(&Local, &mut budget, &mut right, reply));
            assert_eq!(right.slot_count().unwrap(), count, "{invalid:?}");
            assert!(matches!(invalid, Err(Fault::InvalidState)));
            assert_eq!(fuel, budget.used(Resource::Fuel));
            assert_eq!(memory, budget.used(Resource::MemoryBytes));
        }
        assert!(matches!(
            ready(resume.resume(&Local, &mut budget, &mut left, Err(Value::Null))),
            Ok(CallStep::Complete(BuiltinStep::Throw(Value::Null)))
        ));
        let step = ready(resume.resume(&Local, &mut budget, &mut left, Ok(Value::Object(target))))
            .unwrap();
        let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
            panic!("{step:?}")
        };
        assert_eq!(left.prototype(id).unwrap(), Some(target));
    }
}

/// Revoking a constructor while its prototype is read prevents a fallback
/// to its realm. An object result needs no fallback and remains usable.
#[test]
fn revoked_new_target() {
    let mut t = Test::new();
    let target = t.heap.intrinsic(Intrinsic::Object).unwrap();
    let target = t
        .heap
        .create_bound_function(&Local, &mut t.budget, target, None, Value::Null, &[])
        .unwrap();
    let get = t.heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let handler = t.object();
    let name = t
        .heap
        .intern_str(&Local, &mut t.budget, "prototype")
        .unwrap();
    for (method, item) in [
        (Method::Map, Value::Undefined),
        (Method::Set, Value::Null),
        (Method::WeakMap, Value::Null),
        (Method::WeakSet, Value::Undefined),
        (Method::WeakRef, Value::Object(handler)),
        (Method::FinalizationRegistry, Value::Object(target)),
    ] {
        let (proxy, revoke) = t
            .heap
            .create_revocable_proxy(
                &Local,
                &mut t.budget,
                ProxyKind::Constructor,
                ProxySlots { target, handler },
                None,
            )
            .unwrap();
        let args = [item];
        let c = Call {
            new_target: Some(proxy),
            ..call(Value::Undefined, &args)
        };
        let r = requested(
            t.begin(method, c),
            get,
            Value::Undefined,
            &[
                Value::Object(proxy),
                Value::String(name),
                Value::Object(proxy),
            ],
        );
        t.heap.revoke_proxy(&Local, &mut t.budget, revoke).unwrap();
        assert_eq!(outcome(t.resume(r, Ok(Value::Null))), TYPE_ERROR);
        let result = returned(t.resume(r, Ok(Value::Object(handler))));
        assert_eq!(t.heap.prototype(object(result)).unwrap(), Some(handler));
    }
}

/// Set size shortcuts cannot bypass the ordered `GetSetRecord` reads.
/// An inherited proxy observes the original set-like object each time.
#[test]
fn intercepted_set_record() {
    let mut t = Test::new();
    let source = set(&mut t, &[1]);
    let get = t.heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let target = t.object();
    let proxy = t
        .heap
        .create_object(
            &Local,
            &mut t.budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target,
                    handler: target,
                }),
            },
            None,
        )
        .unwrap();
    let other = t
        .heap
        .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let args = [Value::Object(other)];
    let c = call(source, &args);
    let mut step = t.begin(Method::SetIsSubsetOf, c);
    for (name, result) in [
        ("size", Value::Number(0.0)),
        ("has", Value::Object(get)),
        ("keys", Value::Object(get)),
    ] {
        let key = t.heap.intern_str(&Local, &mut t.budget, name).unwrap();
        let r = requested(
            step,
            get,
            Value::Undefined,
            &[Value::Object(proxy), Value::String(key), args[0]],
        );
        assert_eq!(
            outcome(t.resume(r, Err(source))),
            BuiltinStep::Throw(source)
        );
        step = t.resume(r, Ok(result));
    }
    assert_eq!(returned(step), Value::Boolean(false));
}

/// An observation cannot publish a second owner or erase the reverse heap link.
#[test]
fn collection_owners_are_permanent() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let owner = object(map);
    let kind @ ObjectKind::Collection(id) = t.heap.kind(owner).unwrap() else {
        panic!("missing collection")
    };
    ready(t.heap.reserve(&Local, &mut t.budget, 1, 0)).unwrap();
    assert!(matches!(
        t.heap.create_object(&Local, &mut t.budget, kind, None),
        Err(Fault::InvalidState)
    ));
    let other = t
        .heap
        .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(matches!(
        t.heap.replace_kind(&Local, &mut t.budget, other, kind),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        t.heap
            .replace_kind(&Local, &mut t.budget, owner, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.tables.owner(id).unwrap(), owner);
    assert_eq!(t.heap.kind(owner).unwrap(), kind);
    assert_eq!(t.heap.kind(other).unwrap(), ObjectKind::Ordinary);
}

/// An outer rollback must not leave a table pointing at a recycled heap slot.
#[test]
fn nested_collection_publication_is_rejected_and_retryable() {
    let mut t = Test::new();
    let new_target = t.heap.intrinsic(Intrinsic::Map).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(new_target),
        args: &[],
    };
    {
        let mut outer = t.heap.batch();
        assert!(matches!(
            ready(begin(
                &Local,
                &mut t.budget,
                &mut outer,
                &mut t.tables,
                Method::Map,
                call
            )),
            Err(Fault::InvalidState)
        ));
    }
    let map = t.construct(Method::Map, Intrinsic::Map);
    let owner = object(map);
    let ObjectKind::Collection(id) = t.heap.kind(owner).unwrap() else {
        panic!("missing collection")
    };
    assert_eq!(t.tables.owner(id).unwrap(), owner);
}

/// Identical slot numbers in independent realms cannot authorize a foreign clear.
#[test]
fn colliding_collection_stores_are_independent() {
    let mut a = Test::new();
    let mut b = Test::new();
    let map = a.construct(Method::Map, Intrinsic::Map);
    assert_eq!(b.construct(Method::Map, Intrinsic::Map), map);
    b.invoke(Method::MapSet, map, &[Value::Null, Value::Boolean(true)]);
    let clear = ready(begin(
        &Local,
        &mut a.budget,
        &mut a.heap,
        &mut b.tables,
        Method::MapClear,
        call(map, &[]),
    ));
    assert_eq!(
        b.invoke(Method::MapGet, map, &[Value::Null]),
        Value::Boolean(true)
    );
    assert!(matches!(clear, Err(Fault::InvalidState)));
    assert!(matches!(
        a.heap.batch().collections(&mut b.tables),
        Err(Fault::InvalidState)
    ));
    let mut empty = Collections::<Local>::new();
    assert!(matches!(
        a.heap.batch().collections(&mut empty),
        Err(Fault::InvalidState)
    ));
    a.construct(Method::Set, Intrinsic::Set);
}

/// Neither a bare table callback nor template duplication can create an unpaired owner.
#[test]
fn collection_authority_cannot_escape_its_pair() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let before = t.budget.used(Resource::MemoryBytes);
    assert!(matches!(
        ready(t.heap.duplicate(&Local, &mut t.budget)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.budget.used(Resource::MemoryBytes), before);
    ready(t.tables.reserve(&Local, &mut t.budget, 1)).unwrap();
    assert!(matches!(
        t.tables.create(
            jillclimb_collection::Owners::Standalone,
            &Local,
            &mut t.budget,
            jillclimb_collection::Kind::Map,
            |_, _| panic!("must reject before requesting an owner")
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.invoke(Method::MapSize, map, &[]), Value::Number(0.0));
    t.construct(Method::Map, Intrinsic::Map);
}

/// A computed insertion cannot resume on an equally numbered foreign heap and Map.
#[test]
fn suspended_collection_keeps_its_realm() {
    let mut a = Test::new();
    let mut b = Test::new();
    let map = a.construct(Method::Map, Intrinsic::Map);
    assert_eq!(b.construct(Method::Map, Intrinsic::Map), map);
    let callback = a.heap.intrinsic(Intrinsic::Number).unwrap();
    let args = [Value::Null, Value::Object(callback)];
    let c = call(map, &args);
    let r = requested(
        a.begin(Method::MapGetOrInsertComputed, c),
        callback,
        Value::Undefined,
        &[Value::Null],
    );
    let result = Ok(Value::Boolean(true));
    let foreign = ready(resume(
        &Local,
        &mut b.budget,
        &mut b.heap,
        &mut b.tables,
        r,
        result,
    ));
    assert_eq!(
        b.invoke(Method::MapHas, map, &[Value::Null]),
        Value::Boolean(false)
    );
    assert!(matches!(foreign, Err(Fault::InvalidState)));
    assert_eq!(returned(a.resume(r, result)), Value::Boolean(true));
}

/// Replaying an observation must not yield the same entry twice or install a
/// cursor before its owner, which the snapshot reader would reject.
#[test]
fn collection_cursor_cannot_be_replayed_or_relocated() {
    let mut t = Test::new();
    ready(t.heap.reserve(&Local, &mut t.budget, 1, 0)).unwrap();
    let older = t
        .heap
        .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let map = t.construct(Method::Map, Intrinsic::Map);
    t.invoke(Method::MapSet, map, &[Value::Null, Value::Null]);
    let cursor = t.invoke(Method::MapEntries, map, &[]);
    let start = t.heap.kind(object(cursor)).unwrap();
    t.invoke(Method::MapNext, cursor, &[]);
    let rewind = t
        .heap
        .replace_kind(&Local, &mut t.budget, object(cursor), start);
    let end = t.invoke(Method::MapNext, cursor, &[]);
    assert_eq!(t.property(end, "done"), Value::Boolean(true));
    assert!(matches!(rewind, Err(Fault::InvalidState)));
    assert!(matches!(
        t.heap.replace_kind(&Local, &mut t.budget, older, start),
        Err(Fault::InvalidState)
    ));
    ready(t.heap.reserve(&Local, &mut t.budget, 1, 0)).unwrap();
    assert!(matches!(
        t.heap.create_object(&Local, &mut t.budget, start, None),
        Err(Fault::InvalidState)
    ));
}

/// An independently prepared step cannot overwrite a later position.
#[test]
fn stale_collection_step_is_retryable() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    t.invoke(Method::MapSet, map, &[Value::Null, Value::Null]);
    let cursor = t.invoke(Method::MapEntries, map, &[]);
    let mut prepare = || {
        t.heap
            .collection_step(
                &Local,
                &mut t.budget,
                &t.tables,
                object(cursor),
                jillclimb_collection::Kind::Map,
            )
            .unwrap()
            .unwrap()
    };
    let step = prepare();
    let other = prepare();
    t.heap
        .batch()
        .commit_collection_step(&Local, &mut t.budget, other)
        .unwrap();
    assert!(matches!(
        t.heap
            .batch()
            .commit_collection_step(&Local, &mut t.budget, step),
        Err(Fault::InvalidState)
    ));
    let end = t.invoke(Method::MapNext, cursor, &[]);
    assert_eq!(t.property(end, "done"), Value::Boolean(true));
}

/// Live cursor issuance rejects the same weak and Set key modes as restore.
#[test]
fn issuer_requires_a_restorable_mode() {
    let mut t = Test::new();
    for (method, target) in [
        (Method::WeakMap, Intrinsic::WeakMap),
        (Method::Set, Intrinsic::Set),
    ] {
        let owner = object(t.construct(method, target));
        let ObjectKind::Collection(id) = t.heap.kind(owner).unwrap() else {
            panic!("missing collection")
        };
        let prototype = t.heap.intrinsic(Intrinsic::MapIteratorPrototype).unwrap();
        ready(t.heap.reserve(&Local, &mut t.budget, 1, 0)).unwrap();
        let before = t.heap.slot_count().unwrap();
        assert!(matches!(
            t.heap.batch().collections(&mut t.tables).unwrap().iterator(
                &Local,
                &mut t.budget,
                id,
                jillclimb_collection::Mode::Keys,
                prototype
            ),
            Err(Fault::InvalidState)
        ));
        assert_eq!(t.heap.slot_count().unwrap(), before);
    }
}

/// A captured `WeakMap` insertion cannot change brands or use an ineligible
/// symbol from a receiving heap that happens to have the same slot numbers.
#[test]
fn resumed_insertion_requires_a_live_map_and_eligible_key() {
    let mut source = Test::new();
    let map = source.construct(Method::WeakMap, Intrinsic::WeakMap);
    let callback = source.heap.intrinsic(Intrinsic::Number).unwrap();
    let name = source
        .heap
        .intern_str(&Local, &mut source.budget, "weak")
        .unwrap();
    let symbol = source
        .heap
        .create_symbol(&Local, &mut source.budget, Some(name))
        .unwrap();
    let args = [Value::Symbol(symbol), Value::Object(callback)];
    let c = call(map, &args);
    let r = requested(
        source.begin(Method::WeakMapGetOrInsertComputed, c),
        callback,
        Value::Undefined,
        &args[..1],
    );
    for (method, ctor) in [
        (Method::WeakMap, Intrinsic::WeakMap),
        (Method::Map, Intrinsic::Map),
    ] {
        let mut other = Test::new();
        assert_eq!(other.construct(method, ctor), map);
        let name = other
            .heap
            .intern_str(&Local, &mut other.budget, "weak")
            .unwrap();
        assert_eq!(
            other
                .heap
                .registered_symbol(&Local, &mut other.budget, name),
            Ok(symbol)
        );
        let ObjectKind::Collection(id) = other.heap.kind(object(map)).unwrap() else {
            panic!()
        };
        let bytes = other.budget.used(Resource::MemoryBytes);
        assert!(matches!(
            ready(resume(
                &Local,
                &mut other.budget,
                &mut other.heap,
                &mut other.tables,
                r,
                Ok(Value::Null)
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(other.budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(
            other.tables.get(&Local, &mut other.budget, id, args[0]),
            Ok(None)
        );
    }
    assert_eq!(returned(source.resume(r, Ok(Value::Null))), Value::Null);
    assert_eq!(
        source.invoke(Method::WeakMapGet, map, &args[..1]),
        Value::Null
    );
}

/// Another meter cannot publish a cursor on behalf of its stopped payer.
#[test]
fn stopped_collection_cursor_cannot_be_advanced_by_a_peer() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    t.invoke(Method::MapSet, map, &[Value::Null, Value::Null]);
    let cursor = object(t.invoke(Method::MapEntries, map, &[]));
    let before = t.heap.kind(cursor).unwrap();
    let step = t
        .heap
        .collection_step(
            &Local,
            &mut t.budget,
            &t.tables,
            cursor,
            jillclimb_collection::Kind::Map,
        )
        .unwrap()
        .unwrap();
    t.budget.invalidate();
    let mut peer = Budget::new(&Policy::permissive());
    let result = t
        .heap
        .batch()
        .commit_collection_step(&Local, &mut peer, step);
    assert!(
        t.heap.kind(cursor).unwrap() == before,
        "stopped cursor advanced: {result:?}"
    );
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(peer.used(Resource::Fuel), 0);
}

/// Neither entering nor continuing forEach may issue calls on a peer's fuel.
#[test]
fn for_each_keeps_its_payer() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
    t.invoke(Method::MapSet, map, &[Value::Null, map]);
    t.invoke(Method::MapSet, map, &[map, Value::Null]);
    let args = [Value::Object(callback), Value::Null];
    let c = call(map, &args);
    let r = requested(
        t.begin(Method::MapForEach, c),
        callback,
        Value::Null,
        &[map, Value::Null, map],
    );
    let mut peer = Budget::new(&Policy::permissive());
    let first = ready(begin(
        &Local,
        &mut peer,
        &mut t.heap,
        &mut t.tables,
        Method::MapForEach,
        c,
    ));
    let next = ready(resume(
        &Local,
        &mut peer,
        &mut t.heap,
        &mut t.tables,
        r,
        Ok(Value::Undefined),
    ));
    assert!(matches!(first, Err(Fault::InvalidState)));
    assert!(matches!(next, Err(Fault::InvalidState)));
    assert_eq!(peer.used(Resource::Fuel), 0);
    requested(
        t.resume(r, Ok(Value::Undefined)),
        callback,
        Value::Null,
        &[Value::Null, map, map],
    );
}

/// A bare table cannot put a registered symbol into a realm's weak map.
#[test]
fn weak_writes_require_the_owning_heap() {
    let mut t = Test::new();
    let map = t.construct(Method::WeakMap, Intrinsic::WeakMap);
    let ObjectKind::Collection(id) = t.heap.kind(object(map)).unwrap() else {
        panic!("missing weak map")
    };
    let name = t.heap.intern_str(&Local, &mut t.budget, "weak").unwrap();
    let key = Value::Symbol(
        t.heap
            .registered_symbol(&Local, &mut t.budget, name)
            .unwrap(),
    );
    let fuel = t.budget.used(Resource::Fuel);
    let bytes = t.budget.used(Resource::MemoryBytes);
    assert!(matches!(
        t.heap
            .collection_insertion(&mut t.tables, id, key, Value::Null),
        Err(Fault::InvalidState)
    ));
    let result = ready(t.tables.set(&Local, &mut t.budget, id, key, Value::Null));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(t.budget.used(Resource::Fuel), fuel);
    assert_eq!(t.budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(t.tables.size(id).unwrap(), 0);
    t.invoke(Method::WeakMapSet, map, &[map, key]);
    assert_eq!(t.invoke(Method::WeakMapGet, map, &[map]), key);
}

/// A rolled-back object or a matching index in another heap cannot enter a live Map.
#[test]
fn map_writes_require_a_published_owner() {
    let mut a = Test::new();
    let mut b = Test::new();
    let map = a.construct(Method::Map, Intrinsic::Map);
    assert_eq!(b.construct(Method::Map, Intrinsic::Map), map);
    let ObjectKind::Collection(id) = a.heap.kind(object(map)).unwrap() else {
        panic!("missing map")
    };
    let key = Value::Null;
    assert!(matches!(
        b.heap.collection_insertion(&mut a.tables, id, key, map),
        Err(Fault::InvalidState)
    ));
    ready(a.heap.reserve(&Local, &mut a.budget, 1, 0)).unwrap();
    {
        let mut batch = a.heap.batch();
        let temporary = batch
            .create_object(&Local, &mut a.budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert!(matches!(
            batch.collection_insertion(&mut a.tables, id, key, Value::Object(temporary)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            a.tables
                .set_reserved(&Local, &mut a.budget, id, key, Value::Object(temporary)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(a.tables.size(id).unwrap(), 0);
    a.invoke(Method::MapSet, map, &[key, map]);
    assert_eq!(a.invoke(Method::MapGet, map, &[key]), map);
}

/// A suspended difference cannot delete from a colliding Set in another realm.
#[test]
fn difference_keeps_its_copy() {
    let mut a = Test::new();
    let mut b = Test::new();
    let source = set(&mut a, &[1]);
    assert_eq!(set(&mut b, &[1]), source);
    let untouched = set(&mut b, &[1]);
    let ObjectKind::Collection(id) = a.heap.kind(object(source)).unwrap() else {
        panic!("missing set")
    };
    let step = ready(jillclimb_set_operation::Method::Difference.begin(
        &Local,
        &mut a.budget,
        &mut a.heap,
        &mut a.tables,
        id,
        source,
    ))
    .unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!("missing size getter")
    };
    let step = ready(resume.resume(
        &Local,
        &mut a.budget,
        &mut a.heap,
        &mut a.tables,
        Ok(Value::Number(1.0)),
    ))
    .unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!("missing has call")
    };
    let reply = Ok(Value::Boolean(true));
    let fuel = b.budget.used(Resource::Fuel);
    let foreign = ready(resume.resume(&Local, &mut b.budget, &mut b.heap, &mut b.tables, reply));
    let spent = b.budget.used(Resource::Fuel);
    assert_eq!(members(&mut b, untouched), [Value::Number(1.0)]);
    assert!(matches!(foreign, Err(Fault::InvalidState)));
    assert_eq!(fuel, spent);
    let step =
        ready(resume.resume(&Local, &mut a.budget, &mut a.heap, &mut a.tables, reply)).unwrap();
    let CallStep::Complete(BuiltinStep::Return(copy)) = step else {
        panic!("missing difference")
    };
    assert_eq!(copy, untouched);
    assert!(members(&mut a, copy).is_empty());
    assert_eq!(members(&mut a, source), [Value::Number(1.0)]);
}

/// Standalone Set algebra cannot admit a Map as its source.
#[test]
fn difference_needs_a_set() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let ObjectKind::Collection(id) = t.heap.kind(object(map)).unwrap() else {
        panic!("missing map")
    };
    let fuel = t.budget.used(Resource::Fuel);
    assert!(matches!(
        ready(jillclimb_set_operation::Method::Difference.begin(
            &Local,
            &mut t.budget,
            &mut t.heap,
            &mut t.tables,
            id,
            map,
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.budget.used(Resource::Fuel), fuel);
}

/// A delayed adder lookup cannot open an unrelated iterable at the same slot.
#[test]
fn adder_keeps_its_realm() {
    let mut a = Test::new();
    let mut b = Test::new();
    let mut lookup = None;
    for t in [&mut a, &mut b] {
        let items = t.object();
        let callback = t.heap.intrinsic(Intrinsic::Number).unwrap();
        let iter = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        t.define(items, iter, Descriptor::data(Value::Object(callback)));
        let proto = t.heap.intrinsic(Intrinsic::SetPrototype).unwrap();
        t.getter(proto, "add", callback);
        let target = t.heap.intrinsic(Intrinsic::Set).unwrap();
        let step = ready(jillclimb_collection_constructor::begin(
            &Local,
            &mut t.budget,
            &mut t.heap,
            &mut t.tables,
            jillclimb_collection::Kind::Set,
            target,
            Value::Object(items),
        ))
        .unwrap();
        let CallStep::Call { resume, .. } = step else {
            panic!("missing adder")
        };
        lookup.get_or_insert((resume, callback, items));
    }
    let (resume, callback, items) = lookup.unwrap();
    let reply = Ok(Value::Object(callback));
    let before = b.budget.used(Resource::Fuel);
    let foreign = ready(resume.resume(&Local, &mut b.budget, &mut b.heap, &mut b.tables, reply));
    assert!(matches!(foreign, Err(Fault::InvalidState)), "{foreign:?}");
    assert_eq!(before, b.budget.used(Resource::Fuel));
    let valid =
        ready(resume.resume(&Local, &mut a.budget, &mut a.heap, &mut a.tables, reply)).unwrap();
    assert!(
        matches!(valid, CallStep::Call { callee, receiver, .. } if callee == callback && receiver == Value::Object(items))
    );
}

/// Iterator completion cannot resolve the result Map through unrelated tables.
#[test]
fn grouping_keeps_its_tables() {
    let mut t = Test::new();
    let mut peer = Test::new();
    let items = t.object();
    let f = t.heap.intrinsic(Intrinsic::Number).unwrap();
    let iter = PropertyKey::Symbol(t.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    t.define(items, iter, Descriptor::data(Value::Object(f)));
    t.data(items, "next", Value::Object(f));
    let args = [Value::Object(items), Value::Object(f)];
    let mut step = ready(jillclimb_map_group::begin(
        &Local,
        &mut t.budget,
        &mut t.heap,
        call(Value::Undefined, &args),
    ))
    .unwrap();
    for reply in [args[0], args[0], Value::Null] {
        let CallStep::Call { resume, .. } = step else {
            panic!("missing group callback")
        };
        step = ready(resume.resume(&Local, &mut t.budget, &mut t.heap, &mut t.tables, Ok(reply)))
            .unwrap();
    }
    let CallStep::Call { resume, .. } = step else {
        panic!("missing next call")
    };
    t.data(items, "done", Value::Boolean(true));
    assert_eq!(peer.construct(Method::Map, Intrinsic::Map), args[0]);
    let fuel = t.budget.used(Resource::Fuel);
    let foreign = ready(resume.resume(
        &Local,
        &mut t.budget,
        &mut t.heap,
        &mut peer.tables,
        Ok(args[0]),
    ));
    assert!(matches!(foreign, Err(Fault::InvalidState)), "{foreign:?}");
    assert_eq!(t.budget.used(Resource::Fuel), fuel);
    let valid = ready(resume.resume(
        &Local,
        &mut t.budget,
        &mut t.heap,
        &mut t.tables,
        Ok(args[0]),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(map)) = valid else {
        panic!("missing group map")
    };
    assert_ne!(map, args[0]);
    assert_eq!(t.invoke(Method::MapSize, map, &[]), Value::Number(1.0));
}

/// Abandoning a prepared end leaves the cursor open to a later insertion.
#[test]
fn abandoned_end_sees_insertion() {
    let mut t = Test::new();
    let map = t.construct(Method::Map, Intrinsic::Map);
    let cursor = t.invoke(Method::MapEntries, map, &[]);
    let step = t
        .heap
        .collection_step(
            &Local,
            &mut t.budget,
            &t.tables,
            object(cursor),
            jillclimb_collection::Kind::Map,
        )
        .unwrap()
        .unwrap();
    assert!(step.item().is_none());
    t.invoke(Method::MapSet, map, &[Value::Null, Value::Null]);
    let result = t.invoke(Method::MapNext, cursor, &[]);
    assert_eq!(t.property(result, "done"), Value::Boolean(false));
}
