#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_callback::{Resume, Step};
use jillclimb_call::{BuiltinStep, Call, ErrorKind, Source};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    object: ObjectId,
    parent: ObjectId,
    callback: ObjectId,
}

impl Realm {
    fn new(length: f64) -> Self {
        Self::with_budget(length, Budget::new(&Policy::default()))
    }

    fn with_budget(length: f64, mut budget: OwnedBudget) -> Self {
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

    fn array(length: u32) -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 20, 32)).unwrap();
        let parent = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        let callback = heap.intrinsic(Intrinsic::Object).unwrap();
        let object = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length,
                    writable: true,
                },
                Some(parent),
            )
            .unwrap();
        Self {
            budget,
            heap,
            object,
            parent,
            callback,
        }
    }

    fn collected(&mut self, step: Step, values: &[Option<Value>]) {
        let BuiltinStep::Return(Value::Object(output)) = finished(step) else {
            panic!("missing output")
        };
        assert_ne!(output, self.object);
        assert_eq!(
            self.heap.kind(output).unwrap(),
            ObjectKind::Array {
                length: u32::try_from(values.len()).unwrap(),
                writable: true
            }
        );
        for (index, value) in values.iter().enumerate() {
            let key = self
                .heap
                .intern_index(&Local, &mut self.budget, u32::try_from(index).unwrap())
                .unwrap();
            let own = self
                .heap
                .own(&Local, &mut self.budget, output, PropertyKey::String(key))
                .unwrap();
            let actual = own.map(|descriptor| {
                assert!(descriptor.configurable && descriptor.enumerable);
                let Kind::Data {
                    value,
                    writable: true,
                } = descriptor.kind
                else {
                    panic!("expected writable data")
                };
                value
            });
            assert_eq!(actual, *value);
        }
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
        ready(jillclimb_array_callback::call(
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
        ready(jillclimb_array_callback::resume(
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
    let mut limits = Policy::permissive();
    limits.set(Resource::Fuel, Limit::Finite(1000));
    let mut r = Realm::with_budget(f64::INFINITY, Budget::new(&limits));
    let object = Value::Object(r.object);
    let callback = Value::Object(r.callback);
    let step = r.start(ArrayMethod::FindLastIndex, &[callback]);
    let index = Value::Number(9_007_199_254_740_990.0);
    let next = r.requested(step, Value::Undefined, &[Value::Undefined, index, object]);
    assert_eq!(
        finished(r.resume(next, Ok(object))),
        BuiltinStep::Return(index)
    );
    assert!(matches!(
        ready(jillclimb_array_callback::call(
            &Local,
            &mut r.budget,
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

/// Map retains holes and defines own data properties. Filter compacts
/// selected original values despite callback mutation.
#[test]
fn collect_sparse_and_inherited_values() {
    for method in [ArrayMethod::Map, ArrayMethod::Filter] {
        let mut r = Realm::array(3);
        let object = Value::Object(r.object);
        r.define(r.parent, "1", r.getter());
        r.define(r.object, "2", Descriptor::data(Value::Null));
        let getter = r.start(method, &[Value::Object(r.callback)]);
        let next = r.requested(getter, object, &[]);
        let step = r.resume(next, Ok(Value::Boolean(false)));
        let next = r.requested(
            step,
            Value::Undefined,
            &[Value::Boolean(false), Value::Number(1.0), object],
        );
        r.define(r.object, "1", Descriptor::data(Value::Boolean(true)));
        let step = r.resume(next, Ok(object));
        let next = r.requested(
            step,
            Value::Undefined,
            &[Value::Null, Value::Number(2.0), object],
        );
        let result = r.resume(next, Ok(Value::Undefined));
        if method == ArrayMethod::Map {
            r.collected(result, &[None, Some(object), Some(Value::Undefined)]);
        } else {
            r.collected(result, &[Some(Value::Boolean(false))]);
        }
    }
}

/// Callback validation precedes species lookup. A custom constructor
/// receives the right length and an unwritable output raises a guest error.
#[test]
fn species_and_output_rejection() {
    let mut r = Realm::array(1);
    let callback = Value::Object(r.callback);
    let object = Value::Object(r.object);
    r.define(r.object, "constructor", r.getter());
    r.define(r.object, "0", Descriptor::data(Value::Null));
    assert_eq!(
        finished(r.start(ArrayMethod::Map, &[])),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let ctor = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let species = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::Species).unwrap());
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                ctor,
                species,
                Descriptor::data(callback).into()
            )
            .unwrap()
    );
    r.heap
        .prevent_extensions(&Local, &mut r.budget, ctor)
        .unwrap();
    for (method, length) in [(ArrayMethod::Map, 1.0), (ArrayMethod::Filter, 0.0)] {
        let getter = r.start(method, &[callback]);
        let next = r.requested(getter, object, &[]);
        let step = r.resume(next, Ok(Value::Object(ctor)));
        let Step::Forward {
            callee,
            new_target,
            args: Source::Values(args),
            resume,
            ..
        } = step
        else {
            panic!("missing construction")
        };
        assert_eq!(callee, r.callback);
        assert_eq!(new_target, Some(callee));
        assert_eq!(args.as_ref(), [Value::Number(length)]);
        let step = r.resume(resume, Ok(Value::Object(ctor)));
        let next = r.requested(
            step,
            Value::Undefined,
            &[Value::Null, Value::Number(0.0), object],
        );
        assert_eq!(
            finished(r.resume(next, Ok(Value::Boolean(true)))),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// Matching source and result indices do not authorize another heap's
/// map write or the insertion of a captured element into its filter result.
#[test]
fn callback_results_require_the_issuing_heap() {
    for method in [ArrayMethod::Map, ArrayMethod::Filter] {
        let start = |value| {
            let mut r = Realm::array(1);
            r.define(r.object, "0", Descriptor::data(value));
            let step = r.start(method, &[Value::Object(r.callback)]);
            let next = r.requested(
                step,
                Value::Undefined,
                &[value, Value::Number(0.0), Value::Object(r.object)],
            );
            (r, next)
        };
        let first = Value::Number(1.0);
        let second = Value::Number(2.0);
        let (mut owner, next) = start(first);
        let (mut peer, pending) = start(second);
        assert_eq!(owner.object, peer.object);
        let fuel = peer.budget.used(Resource::Fuel);
        let memory = peer.budget.used(Resource::MemoryBytes);
        for reply in [Ok(first), Err(first)] {
            assert!(matches!(
                ready(jillclimb_array_callback::resume(
                    &Local,
                    &mut peer.budget,
                    &mut peer.heap,
                    next,
                    reply
                )),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        assert_eq!(peer.budget.used(Resource::MemoryBytes), memory);
        let result = owner.resume(next, Ok(first));
        owner.collected(result, &[Some(first)]);
        let result = peer.resume(pending, Ok(second));
        peer.collected(result, &[Some(second)]);
    }
}
