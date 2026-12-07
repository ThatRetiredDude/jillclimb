//! Drive each getter, callback and iterator request in a fresh realm.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_object_iterable::{Resume, begin, resume};
use jillclimb_policy::{Budget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Test {
    heap: Heap<Local>,
    budget: Budget,
    f: ObjectId,
    items: ObjectId,
    result: ObjectId,
}

impl Test {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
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

    fn begin(&mut self, method: ObjectMethod) -> Resume {
        let items = Value::Object(self.items);
        let args = [items, Value::Object(self.f)];
        let step = ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call(&args),
        ))
        .unwrap();
        let r = requested(step, self.f, items, &[]);
        self.next(r, Ok(items))
    }

    fn resume(&mut self, r: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        let args = [Value::Object(self.items), Value::Object(self.f)];
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            r,
            call(&args),
            result,
        ))
        .unwrap()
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
    let integer = Value::BigInt(jillclimb_value::BigIntId::new(1));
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
        .set_export(&Local, &mut t.budget, cell, Value::Number(4.0))
        .unwrap();
    let r = t.begin(ObjectMethod::FromEntries);
    let r = t.next(r, Ok(Value::Object(t.result)));
    let object = t.finish(r);
    let key = PropertyKey::String(t.text("0"));
    assert_eq!(t.own(object, key), Value::Number(4.0));
}
