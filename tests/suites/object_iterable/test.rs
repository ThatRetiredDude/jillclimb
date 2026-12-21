//! Drive each getter, callback and iterator request in a fresh realm.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_object_iterable::{Resume, begin, resume};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Test {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    f: ObjectId,
    items: ObjectId,
    result: ObjectId,
}

impl Test {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let f = heap.intrinsic(Intrinsic::Number).unwrap();
        let iter = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator).unwrap());
        let items = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let result = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut t = Self {
            heap,
            budget,
            f,
            items,
            result,
        };
        t.define(items, iter, Descriptor::data(Value::Object(f)));
        t.set(items, "next", Value::Object(f));
        t.set(items, "return", Value::Object(f));
        t
    }

    fn text(&mut self, name: &str) -> StringId {
        self.heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap()
    }

    fn define(&mut self, target: ObjectId, key: PropertyKey, desc: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, target, key, desc.into())
                .unwrap()
        );
    }

    fn set(&mut self, target: ObjectId, name: &str, value: Value) {
        let id = self.text(name);
        self.define(target, PropertyKey::String(id), Descriptor::data(value));
    }

    fn own(&mut self, object: ObjectId, key: PropertyKey) -> Value {
        let d = self
            .heap
            .own(&Local, &mut self.budget, object, key)
            .unwrap()
            .unwrap();
        data_value(d)
    }

    fn start(
        &mut self,
        method: ObjectMethod,
        args: &[Value],
    ) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call(args),
        ))
    }

    fn begin(&mut self, method: ObjectMethod) -> Resume {
        let items = Value::Object(self.items);
        let step = self.start(method, &[items, Value::Object(self.f)]).unwrap();
        let r = requested(step, self.f, items, &[]);
        self.next(r, Ok(items))
    }

    // The library's result object is inaccessible to JavaScript. Use the
    // public heap API to simulate a changed host view while it is suspended.
    fn begin_hidden(&mut self, method: ObjectMethod) -> (ObjectId, Resume) {
        let index = self.heap.slot_count().unwrap();
        let step = self.begin(method);
        assert_eq!(
            self.heap.object_at(index).unwrap(),
            Some(ObjectKind::Ordinary)
        );
        (ObjectId::new(index), step)
    }

    // Suspend both consumers while converting the entry to its property key.
    fn key_conversion(&mut self, method: ObjectMethod) -> (ObjectId, StringId, Resume) {
        let key = self.text("group");
        let entry = Value::Object(self.result);
        self.set(self.result, "value", entry);
        self.set(self.result, "0", entry);
        self.set(self.result, "1", Value::Boolean(true));
        self.set(self.result, "toString", Value::Object(self.f));
        let (target, mut r) = self.begin_hidden(method);
        if method == ObjectMethod::GroupBy {
            r = requested(
                self.resume(r, Ok(entry)),
                self.f,
                Value::Undefined,
                &[entry, Value::Number(0.0)],
            );
        }
        let r = requested(self.resume(r, Ok(entry)), self.f, entry, &[]);
        (target, key, r)
    }

    fn resume(&mut self, r: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        self.reply(r, result).unwrap()
    }

    fn reply(
        &mut self,
        r: Resume,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
        ready(resume(&Local, &mut self.budget, &mut self.heap, r, result))
    }

    fn next(&mut self, r: Resume, result: Result<Value, Value>) -> Resume {
        requested(
            self.resume(r, result),
            self.f,
            Value::Object(self.items),
            &[],
        )
    }

    fn finish(&mut self, r: Resume) -> ObjectId {
        self.set(self.result, "done", Value::Boolean(true));
        let step = self.resume(r, Ok(Value::Object(self.result)));
        let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
            panic!("{step:?}")
        };
        id
    }
}

fn call(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Null,
        new_target: None,
        args,
    }
}

fn data_value(d: Descriptor) -> Value {
    assert!(d.enumerable && d.configurable);
    let Kind::Data {
        value,
        writable: true,
    } = d.kind
    else {
        panic!()
    };
    value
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
    assert_eq!(receiver, this);
    assert_eq!(args.as_ref(), values);
    resume
}

/// Conversion uses the string hint after *both* entry getters complete.
/// A repeated __proto__ becomes an own data property with the latest value.
#[test]
fn entry_order() {
    let mut t = Test::new();
    let value = Value::Object(t.result);
    let from = t.heap.intrinsic(Intrinsic::String).unwrap();
    let convert = t.heap.intrinsic(Intrinsic::Boolean).unwrap();
    let key = t.text("__proto__");
    let hint = t.text("string");
    let exotic = t.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    t.define(
        t.result,
        PropertyKey::Symbol(exotic),
        Descriptor::data(Value::Object(convert)),
    );
    for (name, get) in [("0", t.f), ("1", from)] {
        let id = t.text(name);
        t.define(
            t.result,
            PropertyKey::String(id),
            Descriptor {
                kind: Kind::Accessor {
                    get: Some(get),
                    set: None,
                },
                enumerable: false,
                configurable: true,
            },
        );
    }
    t.set(t.result, "value", value);
    let mut r = t.begin(ObjectMethod::FromEntries);
    for item in [Value::Boolean(true), value] {
        r = requested(t.resume(r, Ok(value)), t.f, value, &[]);
        r = requested(t.resume(r, Ok(value)), from, value, &[]);
        r = requested(
            t.resume(r, Ok(item)),
            convert,
            value,
            &[Value::String(hint)],
        );
        r = t.next(r, Ok(Value::String(key)));
    }
    let target = t.finish(r);
    assert_eq!(
        t.heap.prototype(target).unwrap(),
        Some(t.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    assert_eq!(t.own(target, PropertyKey::String(key)), value);
}

/// Group keys are property keys. Numeric zero merges with string zero,
/// and a symbol keeps its identity on the null-prototype result.
#[test]
fn symbol_and_number_groups() {
    let mut t = Test::new();
    let zero = t.text("0");
    let symbol = t.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    let mut r = t.begin(ObjectMethod::GroupBy);
    for (i, key) in (0..).zip([
        Value::Number(-0.0),
        Value::Symbol(symbol),
        Value::String(zero),
    ]) {
        let item = Value::Number(f64::from(i));
        t.set(t.result, "value", item);
        r = requested(
            t.resume(r, Ok(Value::Object(t.result))),
            t.f,
            Value::Undefined,
            &[item, item],
        );
        r = t.next(r, Ok(key));
    }
    let target = t.finish(r);
    assert_eq!(t.heap.prototype(target).unwrap(), None);
    let z = PropertyKey::String(zero);
    let Value::Object(first) = t.own(target, z) else {
        panic!()
    };
    let Value::Object(second) = t.own(target, PropertyKey::Symbol(symbol)) else {
        panic!()
    };
    let one = PropertyKey::String(t.text("1"));
    assert_eq!(t.own(first, z), Value::Number(0.0));
    assert_eq!(t.own(first, one), Value::Number(2.0));
    assert_eq!(t.own(second, z), Value::Number(1.0));
}

/// Invalid entries and failed key conversion close the iterator.
/// A throw during close cannot replace the original failure.
#[test]
fn close_on_consumer_failure() {
    let mut t = Test::new();
    let value = Value::Object(t.result);
    let r = t.begin(ObjectMethod::FromEntries);
    let r = t.next(r, Ok(value));
    assert!(matches!(
        t.resume(r, Err(value)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let r = t.begin(ObjectMethod::GroupBy);
    let r = requested(
        t.resume(r, Ok(value)),
        t.f,
        Value::Undefined,
        &[Value::Undefined, Value::Number(0.0)],
    );
    t.set(t.result, "toString", Value::Object(t.f));
    let r = requested(t.resume(r, Ok(value)), t.f, value, &[]);
    let r = t.next(r, Err(value));
    assert!(
        matches!(t.resume(r, Err(Value::Null)),CallStep::Complete(BuiltinStep::Throw(e)) if e == value)
    );
}

/// A callback returning a nonzero integer requests the retained formatter
/// and uses its string result as the group name.
#[test]
fn bigint_key() {
    let mut t = Test::new();
    let value = Value::Object(t.result);
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let format = t.heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    let r = t.begin(ObjectMethod::GroupBy);
    let r = requested(
        t.resume(r, Ok(value)),
        t.f,
        Value::Undefined,
        &[Value::Undefined, Value::Number(0.0)],
    );
    let r = requested(t.resume(r, Ok(integer)), format, integer, &[]);
    let key = t.text("123");
    let r = t.next(r, Ok(Value::String(key)));
    let target = t.finish(r);
    let Value::Object(group) = t.own(target, PropertyKey::String(key)) else {
        panic!()
    };
    let zero = PropertyKey::String(t.text("0"));
    assert_eq!(t.own(group, zero), Value::Undefined);
}

/// Inherited traps receive the entry, with "0" read before "1".
/// A throw from the second read takes precedence over iterator close errors.
#[test]
fn intercepted_entry() {
    let mut t = Test::new();
    let proxy = t
        .heap
        .create_object(
            &Local,
            &mut t.budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target: t.items,
                    handler: t.items,
                }),
            },
            None,
        )
        .unwrap();
    let entry = t
        .heap
        .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let entry = Value::Object(entry);
    t.set(t.result, "value", entry);
    let get = t.heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let mut r = t.begin(ObjectMethod::FromEntries);
    let mut result = Value::Object(t.result);
    for name in ["0", "1"] {
        let key = Value::String(t.text(name));
        r = requested(
            t.resume(r, Ok(result)),
            get,
            Value::Undefined,
            &[Value::Object(proxy), key, entry],
        );
        result = Value::Undefined;
    }
    let r = t.next(r, Err(entry));
    assert!(matches!(t.resume(r, Err(Value::Null)),
        CallStep::Complete(BuiltinStep::Throw(error)) if error == entry));
}

/// Reading an uninitialized namespace export closes the iterator even
/// when the entry read failed immediately without calling guest code.
#[test]
fn uninitialized_entry() {
    let mut t = Test::new();
    let ns = ready(t.heap.create_namespace(&Local, &mut t.budget, 0)).unwrap();
    let name = t.text("1");
    let mut batch = t.heap.batch();
    let cell = batch.create_export(&Local, &mut t.budget, 1, None).unwrap();
    batch.commit();
    t.heap
        .prepend_export(
            &Local,
            &mut t.budget,
            ns,
            name,
            jillclimb_heap::NamespaceTarget::Cell(cell),
        )
        .unwrap();
    let entry = t
        .heap
        .create_object(&Local, &mut t.budget, ObjectKind::Ordinary, Some(ns))
        .unwrap();
    t.set(entry, "0", Value::Number(0.0));
    t.set(t.result, "value", Value::Object(entry));
    let r = t.begin(ObjectMethod::FromEntries);
    let r = t.next(r, Ok(Value::Object(t.result)));
    assert!(matches!(
        t.resume(r, Err(Value::Null)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Reference))
    ));
    t.heap
        .edit_export(cell, 1)
        .unwrap()
        .set(&Local, &mut t.budget, Value::Number(4.0))
        .unwrap();
    let r = t.begin(ObjectMethod::FromEntries);
    let r = t.next(r, Ok(Value::Object(t.result)));
    let object = t.finish(r);
    let key = PropertyKey::String(t.text("0"));
    assert_eq!(t.own(object, key), Value::Number(4.0));
}

/// A consumer must recheck its hidden result after key conversion. If a
/// definition fails, even the new group's staged array must disappear.
#[test]
fn nonextensible_result_after_key_conversion() {
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [ObjectMethod::FromEntries, ObjectMethod::GroupBy] {
            let mut t = Test::with_policy(&policy);
            let (target, key, r) = t.key_conversion(method);
            t.heap
                .prevent_extensions(&Local, &mut t.budget, target)
                .unwrap();
            let slots = t.heap.slot_count().unwrap();
            assert!(matches!(
                t.reply(r, Ok(Value::String(key))),
                Err(Fault::InvalidState)
            ));
            assert_eq!(t.heap.slot_count().unwrap(), slots);
            assert!(
                t.heap
                    .own(&Local, &mut t.budget, target, PropertyKey::String(key))
                    .unwrap()
                    .is_none()
            );
        }
    }
}

/// The group must still be an own data property naming a writable array
/// after a callback. A refused append leaves its length and first item intact.
#[test]
fn changed_group_after_callback() {
    enum Change {
        Accessor,
        Primitive,
        Ordinary,
        NoExtensions,
        Full,
    }
    for policy in [Policy::default(), Policy::permissive()] {
        for change in [
            Change::Accessor,
            Change::Primitive,
            Change::Ordinary,
            Change::NoExtensions,
            Change::Full,
        ] {
            let mut t = Test::with_policy(&policy);
            let key = t.text("group");
            let item = Value::Object(t.items);
            t.set(t.result, "value", item);
            let (target, r) = t.begin_hidden(ObjectMethod::GroupBy);
            let callback = |t: &mut Test, step, index| {
                requested(
                    t.resume(step, Ok(Value::Object(t.result))),
                    t.f,
                    Value::Undefined,
                    &[item, Value::Number(index)],
                )
            };
            let r = callback(&mut t, r, 0.0);
            let next = t.next(r, Ok(Value::String(key)));
            let Value::Object(group) = t.own(target, PropertyKey::String(key)) else {
                panic!()
            };
            let r = callback(&mut t, next, 1.0);
            match change {
                Change::Accessor => t.define(
                    target,
                    PropertyKey::String(key),
                    Descriptor {
                        kind: Kind::Accessor {
                            get: Some(t.f),
                            set: None,
                        },
                        enumerable: true,
                        configurable: true,
                    },
                ),
                Change::Primitive => t.set(target, "group", Value::Null),
                Change::Ordinary => t.set(target, "group", item),
                Change::NoExtensions => t
                    .heap
                    .prevent_extensions(&Local, &mut t.budget, group)
                    .unwrap(),
                Change::Full => assert!(
                    t.heap
                        .set_array_length(&Local, &mut t.budget, group, u32::MAX)
                        .unwrap()
                ),
            }
            let slots = t.heap.slot_count().unwrap();
            let shape = t.heap.kind(group).unwrap();
            let error = t.reply(r, Ok(Value::String(key))).unwrap_err();
            if matches!(change, Change::Full) {
                assert!(matches!(error, Fault::Overflow));
            } else {
                assert!(matches!(error, Fault::InvalidState));
            }
            assert_eq!(t.heap.slot_count().unwrap(), slots);
            assert_eq!(t.heap.kind(group).unwrap(), shape);
            let first = PropertyKey::String(t.text("0"));
            assert_eq!(t.own(group, first), item);
        }
    }
}

/// Invalid guest callbacks reject before iterator lookup. A misrouted
/// internal method is a terminal fault. Neither allocates a result object.
#[test]
fn admission_before_iterator_lookup() {
    let mut t = Test::new();
    let symbol = t.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    t.define(
        t.items,
        PropertyKey::Symbol(symbol),
        Descriptor {
            kind: Kind::Accessor {
                get: Some(t.f),
                set: None,
            },
            enumerable: true,
            configurable: true,
        },
    );
    let slots = t.heap.slot_count().unwrap();
    let items = Value::Object(t.items);
    let f = Value::Object(t.f);
    for args in [[items, Value::Null], [items, items], [Value::Null, f]] {
        assert!(matches!(
            t.start(ObjectMethod::GroupBy, &args),
            Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
        ));
    }
    assert!(matches!(
        t.start(ObjectMethod::Create, &[items, f]),
        Err(Fault::InvalidState)
    ));
    assert_eq!(t.heap.slot_count().unwrap(), slots);
    let step = t.start(ObjectMethod::GroupBy, &[items, f]).unwrap();
    let r = requested(step, t.f, items, &[]);
    assert!(
        matches!(t.resume(r, Err(f)), CallStep::Complete(BuiltinStep::Throw(value)) if value == f)
    );
}

/// The last two fuel charges publish an own property and request the next
/// item. A failed definition must roll back even the group's staged array.
#[test]
fn publication_budget() {
    for method in [ObjectMethod::GroupBy, ObjectMethod::FromEntries] {
        let mut complete = Test::new();
        let (target, key, r) = complete.key_conversion(method);
        let before = complete.heap.slot_count().unwrap();
        let r = complete.next(r, Ok(Value::String(key)));
        let fuel = complete.budget.used(Resource::Fuel);
        let after = complete.heap.slot_count().unwrap();
        assert!(after > before);
        assert_eq!(complete.finish(r), target);

        for mut policy in [Policy::default(), Policy::permissive()] {
            for missing in [2, 1, 0] {
                policy.set(Resource::Fuel, Limit::Finite(fuel - missing));
                let mut t = Test::with_policy(&policy);
                let (target, key, r) = t.key_conversion(method);
                let step = t.reply(r, Ok(Value::String(key)));
                if missing == 0 {
                    requested(step.unwrap(), t.f, Value::Object(t.items), &[]);
                } else {
                    assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                    assert!(matches!(
                        t.budget.check(&Local),
                        Err(Fault::Exhausted(Resource::Fuel))
                    ));
                }
                assert_eq!(t.budget.used(Resource::Fuel), fuel - missing);

                // Inspect the hidden heap through read-only methods. The
                // stopped meter of the iterator must remain untouched.
                let mut inspection = Budget::new(&Policy::default());
                let property = t
                    .heap
                    .own(&Local, &mut inspection, target, PropertyKey::String(key))
                    .unwrap();
                if missing == 2 {
                    assert!(property.is_none());
                    assert_eq!(t.heap.slot_count().unwrap(), before);
                    continue;
                }
                assert_eq!(t.heap.slot_count().unwrap(), after);
                let value = data_value(property.unwrap());
                if method == ObjectMethod::GroupBy {
                    let Value::Object(group) = value else {
                        panic!()
                    };
                    let mut member = [Value::Undefined];
                    assert!(
                        t.heap
                            .try_copy_dense_array(&Local, &mut inspection, group, &mut member)
                            .unwrap()
                    );
                    assert_eq!(member, [Value::Object(t.result)]);
                } else {
                    assert_eq!(value, Value::Boolean(true));
                }
            }
        }
    }
}

// A key conversion releases the heap borrow, but cannot publish into
// another consumer's hidden target even at identical slot numbers.
#[test]
fn suspended_keys_stay_with_their_hidden_target() {
    for method in [ObjectMethod::FromEntries, ObjectMethod::GroupBy] {
        let mut a = Test::new();
        let mut b = Test::new();
        let (target, key, first) = a.key_conversion(method);
        let (other, same, second) = b.key_conversion(method);
        assert_eq!((target, key), (other, same));
        let fuel = b.budget.used(Resource::Fuel);
        let slots = b.heap.slot_count().unwrap();
        for reply in [Ok(Value::String(key)), Err(Value::Null)] {
            let outcome = b.reply(first, reply);
            assert!(matches!(outcome, Err(Fault::InvalidState)), "{outcome:?}");
        }
        assert_eq!(b.budget.used(Resource::Fuel), fuel);
        assert_eq!(b.heap.slot_count().unwrap(), slots);
        let next = a.next(first, Ok(Value::String(key)));
        assert!(matches!(
            b.reply(next, Ok(Value::Object(b.result))),
            Err(Fault::InvalidState)
        ));
        assert_eq!(b.budget.used(Resource::Fuel), fuel);
        let peer = b.next(second, Ok(Value::String(key)));
        assert_eq!(a.finish(next), target);
        assert_eq!(b.finish(peer), other);
    }
}

/// Equal callback and iterator IDs in another heap do not confer ownership.
#[test]
fn grouping_stays_on_the_validating_heap() {
    use jillclimb_iterable_entries::{Entry, Progress, Source};

    let mut a = Test::new();
    let mut b = Test::new();
    assert_eq!((a.f, a.items, a.result), (b.f, b.items, b.result));
    a.set(a.items, "mark", Value::Number(1.0));
    b.set(b.items, "mark", Value::Number(2.0));
    let items = Value::Object(a.items);
    let callback = Value::Object(a.f);
    let source = Source::group_by(&mut a.heap, items, callback)
        .unwrap()
        .unwrap();
    let fuel = b.budget.used(Resource::Fuel);
    let wrong = ready(source.open(&Local, &mut b.budget, &mut b.heap));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    let source = Source::group_by(&mut a.heap, items, callback)
        .unwrap()
        .unwrap();
    let step = ready(source.open(&Local, &mut a.budget, &mut a.heap)).unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!()
    };
    let Progress::Step(CallStep::Call { resume, .. }) = resume
        .resume(&Local, &mut a.budget, &a.heap, Ok(items))
        .unwrap()
    else {
        panic!()
    };
    a.set(a.result, "value", items);
    let Progress::Step(CallStep::Call { resume, .. }) = resume
        .resume(&Local, &mut a.budget, &a.heap, Ok(Value::Object(a.result)))
        .unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        resume.resume(&Local, &mut b.budget, &a.heap, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        resume.resume(&Local, &mut a.budget, &a.heap.batch(), Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    let wrong = resume.resume(&Local, &mut b.budget, &b.heap, Ok(Value::Null));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    let Progress::Item(cursor, Entry::Pair(Value::Null, item)) = resume
        .resume(&Local, &mut a.budget, &a.heap, Ok(Value::Null))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(item, items);
    let mark = PropertyKey::String(a.text("mark"));
    assert_eq!(a.own(a.items, mark), Value::Number(1.0));
    assert!(matches!(
        cursor.advance(&Local, &mut b.budget, &b.heap),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        cursor.close(
            &Local,
            &mut b.budget,
            &b.heap,
            BuiltinStep::Throw(Value::Null)
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    cursor.advance(&Local, &mut a.budget, &a.heap).unwrap();
}
