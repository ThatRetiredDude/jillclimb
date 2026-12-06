#![forbid(unsafe_code)]
#![cfg(test)]

use array_callback::{Resume, Step};
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Builtin};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
    object: ObjectId,
    parent: ObjectId,
    callback: ObjectId,
}

impl Realm {
    fn new(length: f64) -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
        let parent = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let object = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
            .unwrap();
        let callback = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::Array(ArrayMethod::IsArray)),
                None,
            )
            .unwrap();
        let mut realm = Self {
            budget,
            heap,
            object,
            parent,
            callback,
        };
        realm.define(object, "length", Descriptor::data(Value::Number(length)));
        realm
    }

    fn define(&mut self, object: ObjectId, key: &str, descriptor: Descriptor) {
        let key = self.heap.intern_str(&Local, &mut self.budget, key).unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::String(key),
                    descriptor.into()
                )
                .unwrap()
        );
    }

    fn getter(&self) -> Descriptor {
        Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(self.callback),
                set: None,
            },
        }
    }

    fn start(&mut self, method: ArrayMethod, args: &[Value]) -> Step {
        ready(array_callback::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver: Value::Object(self.object),
                new_target: None,
                args,
            },
        ))
        .unwrap()
    }

    fn requested(&self, step: Step, this: Value, arguments: &[Value]) -> Resume {
        let Step::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.callback);
        assert_eq!(receiver, this);
        assert_eq!(args.as_ref(), arguments);
        resume
    }

    fn resume(&mut self, next: Resume, result: Result<Value, Value>) -> Step {
        ready(array_callback::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }
}

fn finished(step: Step) -> BuiltinStep {
    let Step::Complete(result) = step else {
        panic!("{step:?}")
    };
    result
}

/// Capture length once but observe later edits, inherited elements, and holes.
#[test]
fn foreach_captures_range_only() {
    let mut r = Realm::new(3.75);
    let object = Value::Object(r.object);
    r.define(r.parent, "0", Descriptor::data(Value::Undefined));
    let first = r.start(
        ArrayMethod::ForEach,
        &[Value::Object(r.callback), Value::Null],
    );
    let next = r.requested(
        first,
        Value::Null,
        &[Value::Undefined, Value::Number(0.0), object],
    );
    r.define(r.object, "length", Descriptor::data(Value::Number(5.0)));
    r.define(r.object, "2", Descriptor::data(Value::Boolean(false)));
    r.define(r.object, "3", r.getter());
    let last = r.resume(next, Ok(Value::Boolean(false)));
    let next = r.requested(
        last,
        Value::Null,
        &[Value::Boolean(false), Value::Number(2.0), object],
    );
    assert_eq!(
        finished(r.resume(next, Ok(object))),
        BuiltinStep::Return(Value::Undefined)
    );
}

/// Reduction without an initial value consumes the first present property.
/// An explicit undefined instead invokes the reducer for that property.
#[test]
fn reductions_preserve_direction_and_omission() {
    let mut r = Realm::new(4.0);
    let object = Value::Object(r.object);
    let callback = Value::Object(r.callback);
    assert_eq!(
        finished(r.start(ArrayMethod::Reduce, &[callback])),
        BuiltinStep::Error(ErrorKind::Type)
    );
    r.define(r.object, "0", Descriptor::data(Value::Null));
    r.define(r.parent, "2", r.getter());
    let getter = r.start(ArrayMethod::ReduceRight, &[callback]);
    let next = r.requested(getter, object, &[]);
    let callback_step = r.resume(next, Ok(Value::Boolean(true)));
    let next = r.requested(
        callback_step,
        Value::Undefined,
        &[
            Value::Boolean(true),
            Value::Null,
            Value::Number(0.0),
            object,
        ],
    );
    assert_eq!(
        finished(r.resume(next, Ok(object))),
        BuiltinStep::Return(object)
    );
    let step = r.start(ArrayMethod::Reduce, &[callback, Value::Undefined]);
    let next = r.requested(
        step,
        Value::Undefined,
        &[Value::Undefined, Value::Null, Value::Number(0.0), object],
    );
    assert_eq!(
        finished(r.resume(next, Err(Value::Null))),
        BuiltinStep::Throw(Value::Null)
    );
}

/// Find predicates visit holes. Last variants start at the largest captured
/// index, and a matching value is retained even if the callback overwrites it.
#[test]
fn find_holes_and_mutation() {
    let mut r = Realm::new(2.0);
    let object = Value::Object(r.object);
    let args = [Value::Object(r.callback), Value::Number(1.0)];
    for (method, index, found) in [
        (ArrayMethod::Find, 0.0, Value::Undefined),
        (ArrayMethod::FindIndex, 0.0, Value::Number(0.0)),
        (ArrayMethod::FindLast, 1.0, Value::Null),
        (ArrayMethod::FindLastIndex, 1.0, Value::Number(1.0)),
    ] {
        r.define(r.object, "1", Descriptor::data(Value::Null));
        let observed = if index == 0.0 {
            Value::Undefined
        } else {
            Value::Null
        };
        let step = r.start(method, &args);
        let next = r.requested(step, args[1], &[observed, Value::Number(index), object]);
        r.define(r.object, "1", Descriptor::data(object));
        assert_eq!(
            finished(r.resume(next, Ok(object))),
            BuiltinStep::Return(found)
        );
    }
}

/// Truthy and falsy callback values short-circuit before the next getter.
#[test]
fn short_circuit() {
    let mut r = Realm::new(2.0);
    let object = Value::Object(r.object);
    r.define(r.object, "0", Descriptor::data(Value::Null));
    r.define(r.object, "1", r.getter());
    for (method, result, answer) in [
        (ArrayMethod::Every, Value::Number(f64::NAN), false),
        (ArrayMethod::Some, object, true),
    ] {
        let step = r.start(method, &[Value::Object(r.callback)]);
        let next = r.requested(
            step,
            Value::Undefined,
            &[Value::Null, Value::Number(0.0), object],
        );
        assert_eq!(
            finished(r.resume(next, Ok(result))),
            BuiltinStep::Return(Value::Boolean(answer))
        );
    }
}

/// A throwing length getter takes precedence over a missing callback.
/// Empty receivers still require a callable predicate.
#[test]
fn getter_before_callback_check() {
    let mut r = Realm::new(0.0);
    r.define(r.object, "length", r.getter());
    let step = r.start(ArrayMethod::Every, &[]);
    let next = r.requested(step, Value::Object(r.object), &[]);
    assert_eq!(
        finished(r.resume(next, Err(Value::Null))),
        BuiltinStep::Throw(Value::Null)
    );
    let step = r.start(ArrayMethod::Some, &[]);
    let next = r.requested(step, Value::Object(r.object), &[]);
    assert_eq!(
        finished(r.resume(next, Ok(Value::Number(0.0)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A 53-bit range stays exact in reverse and consumes fuel at missing
/// positions even when no callbacks would be invoked.
#[test]
fn sparse_large_ranges_are_metered() {
    let mut r = Realm::new(f64::INFINITY);
    let object = Value::Object(r.object);
    let callback = Value::Object(r.callback);
    let step = r.start(ArrayMethod::FindLastIndex, &[callback]);
    let index = Value::Number(9_007_199_254_740_990.0);
    let next = r.requested(step, Value::Undefined, &[Value::Undefined, index, object]);
    assert_eq!(
        finished(r.resume(next, Ok(object))),
        BuiltinStep::Return(index)
    );
    let mut limits = Policy::permissive();
    limits.set(Resource::Fuel, Limit::Finite(1000));
    let mut budget = Budget::new(&limits);
    assert!(matches!(
        ready(array_callback::call(
            &Local,
            &mut budget,
            &mut r.heap,
            ArrayMethod::Every,
            Call {
                receiver: object,
                new_target: None,
                args: &[callback]
            }
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
