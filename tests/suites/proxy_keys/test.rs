//! Observable request order and scratch ownership for proxy key traps.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_key_list::Array;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_proxy_keys::{Resume, begin, resume};
use jillclimb_value::{PropertyKey, Value};

struct Test {
    heap: Heap<Local>,
    budget: Budget,
    slots: ProxySlots,
    array: Value,
}

impl Test {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 5, 7)).unwrap();
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let handler = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let array = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let name = heap.intern_str(&Local, &mut budget, "ownKeys").unwrap();
        let trap = heap.intrinsic(Intrinsic::Object).unwrap();
        assert!(
            heap.define(
                &Local,
                &mut budget,
                handler,
                PropertyKey::String(name),
                Descriptor::data(Value::Object(trap)).into()
            )
            .unwrap()
        );
        Self {
            heap,
            budget,
            slots: ProxySlots { target, handler },
            array: Value::Object(array),
        }
    }

    fn request(&self, step: CallStep<Resume>, fun: Intrinsic, arguments: &[Value]) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected guest call, got {step:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(fun).unwrap());
        assert_eq!(args.as_ref(), arguments);
        if fun == Intrinsic::Object {
            assert_eq!(receiver, Value::Object(self.slots.handler));
        }
        resume
    }

    fn next(&mut self, next: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }

    fn text(&mut self, name: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, name.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn length(&mut self, n: f64) -> CallStep<Resume> {
        let step = ready(begin(&Local, &mut self.budget, &mut self.heap, self.slots)).unwrap();
        let start = self.request(step, Intrinsic::Object, &[Value::Object(self.slots.target)]);
        let step = self.next(start, Ok(self.array));
        let length = self.text("length");
        let next = self.request(step, Intrinsic::ReflectGet, &[self.array, length]);
        self.next(next, Ok(Value::Number(n)))
    }

    fn read(&mut self, step: CallStep<Resume>, i: usize) -> Resume {
        let key = self.text(&i.to_string());
        self.request(step, Intrinsic::ReflectGet, &[self.array, key])
    }

    fn report(&mut self, keys: &[Value], extensible: bool, actual: &[Value]) -> CallStep<Resume> {
        let mut step = self.length(f64::from(u32::try_from(keys.len()).unwrap()));
        for (i, &key) in keys.iter().enumerate() {
            let elem = self.read(step, i);
            step = self.next(elem, Ok(key));
        }
        let target = [Value::Object(self.slots.target)];
        let next = self.request(step, Intrinsic::ReflectIsExtensible, &target);
        let step = self.next(next, Ok(Value::Boolean(extensible)));
        let next = self.request(step, Intrinsic::ReflectOwnKeys, &target);
        let (slots, units) = jillclimb_array_like::list_capacity(actual.len()).unwrap();
        ready(self.heap.reserve(&Local, &mut self.budget, slots, units)).unwrap();
        let array =
            jillclimb_array_like::array_from_list(&Local, &mut self.budget, &mut self.heap, actual)
                .unwrap();
        self.next(next, Ok(Value::Object(array)))
    }

    fn property(&self, step: CallStep<Resume>, name: Value) -> Resume {
        self.request(
            step,
            Intrinsic::ReflectGetOwnPropertyDescriptor,
            &[Value::Object(self.slots.target), name],
        )
    }

    fn descriptor(&mut self, next: Resume, configurable: bool) -> CallStep<Resume> {
        ready(self.heap.reserve(
            &Local,
            &mut self.budget,
            jillclimb_descriptor_value::SLOTS,
            jillclimb_descriptor_value::UNITS,
        ))
        .unwrap();
        let d = Descriptor {
            configurable,
            ..Descriptor::data(Value::Undefined)
        };
        let id = jillclimb_descriptor_value::from_descriptor(
            &Local,
            &mut self.budget,
            &mut self.heap,
            d,
        )
        .unwrap();
        self.next(next, Ok(Value::Object(id)))
    }

    fn finish(&mut self, step: CallStep<Resume>, expected: &[Value]) {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            panic!("expected a list, got {step:?}")
        };
        assert!(!self.heap.has_work());
        let mut array = Array::new(&self.heap, value).unwrap();
        for &key in expected {
            assert_eq!(
                array.next(&Local, &mut self.budget, &self.heap).unwrap(),
                PropertyKey::from_value(key)
            );
        }
        assert_eq!(
            array.next(&Local, &mut self.budget, &self.heap).unwrap(),
            None
        );
    }
}

fn diagnostic(test: &Test, step: CallStep<Resume>) {
    let CallStep::Complete(BuiltinStep::Throw(Value::Object(id))) = step else {
        panic!("expected a diagnosed TypeError, got {step:?}");
    };
    assert_eq!(
        test.heap.prototype(id).unwrap(),
        Some(test.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
}

/// An invalid element stops immediately even when the reported length is
/// huge. A duplicate does not prevent later getters from throwing.
#[test]
fn invalid_results() {
    let mut test = Test::new(&Policy::default());
    let name = test.text("a");
    let step = test.length(f64::INFINITY);
    let token = test.read(step, 0);
    let step = test.next(token, Ok(Value::Null));
    diagnostic(&test, step);
    assert!(!test.heap.has_work());
    for last in [Ok(name), Err(test.array)] {
        let mut step = test.length(3.0);
        for i in 0..2 {
            let token = test.read(step, i);
            step = test.next(token, Ok(name));
        }
        let token = test.read(step, 2);
        let step = test.next(token, last);
        if last.is_ok() {
            assert!(matches!(
                step,
                CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
            ));
        } else {
            assert!(matches!(step,CallStep::Complete(BuiltinStep::Throw(v)) if v==test.array));
        }
        assert!(!test.heap.has_work());
    }
}

/// A closed target requires the exact set in any order. An extensible
/// target permits extras and omission of configurable keys.
#[test]
fn exact_and_required_keys() {
    let mut test = Test::new(&Policy::default());
    let name = test.text("a");
    let sym = Value::Symbol(test.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let keys = [sym, name];
    let mut step = test.report(&keys, false, &[name, sym]);
    for key in [name, sym] {
        let token = test.property(step, key);
        step = test.descriptor(token, false);
    }
    test.finish(step, &keys);
    for configurable in [true, false] {
        let step = test.report(&[sym], true, &[name]);
        let token = test.property(step, name);
        let step = test.descriptor(token, configurable);
        if configurable {
            test.finish(step, &[sym]);
        } else {
            diagnostic(&test, step);
        }
    }
    let step = test.report(&[name], false, &[]);
    diagnostic(&test, step);
    assert!(!test.heap.has_work());
}

/// All target descriptors are read even if a mismatch is certain.
/// An abrupt later descriptor outranks a missing non-configurable key.
#[test]
fn later_throw() {
    let mut test = Test::new(&Policy::default());
    let a = test.text("a");
    let b = test.text("b");
    let step = test.report(&[], false, &[a, b]);
    let token = test.property(step, a);
    let step = test.descriptor(token, false);
    let token = test.property(step, b);
    let thrown = Value::Object(test.slots.handler);
    assert!(
        matches!(test.next(token,Err(thrown)),CallStep::Complete(BuiltinStep::Throw(v)) if v==thrown)
    );
    assert!(!test.heap.has_work());
}

/// A malformed isExtensible reply releases only the inner key list.
/// Early, out-of-order and expired continuations leave the outer list alone.
#[test]
fn nested_list_ownership() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Test::new(&policy);
        let a = test.text("a");
        let target = [Value::Object(test.slots.target)];
        let step = test.length(1.0);
        let token = test.read(step, 0);
        let bytes = test.budget.used(Resource::MemoryBytes);
        let step = test.next(token, Ok(a));
        let outer = test.request(step, Intrinsic::ReflectIsExtensible, &target);
        assert!(test.budget.used(Resource::MemoryBytes) > bytes);

        let step = ready(begin(&Local, &mut test.budget, &mut test.heap, test.slots)).unwrap();
        let early = test.request(step, Intrinsic::Object, &target);
        early.abandon(&mut test.budget, &mut test.heap).unwrap();
        assert!(test.heap.has_work());

        let step = test.length(1.0);
        let token = test.read(step, 0);
        let step = test.next(token, Ok(a));
        let inner = test.request(step, Intrinsic::ReflectIsExtensible, &target);
        assert!(matches!(
            outer.abandon(&mut test.budget, &mut test.heap),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(resume(
                &Local,
                &mut test.budget,
                &mut test.heap,
                inner,
                Ok(Value::Null)
            )),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            inner.abandon(&mut test.budget, &mut test.heap),
            Err(Fault::InvalidState)
        ));

        let step = test.next(outer, Ok(Value::Boolean(true)));
        let next = test.request(step, Intrinsic::ReflectOwnKeys, &target);
        next.abandon(&mut test.budget, &mut test.heap).unwrap();
        assert!(!test.heap.has_work());
        assert_eq!(test.budget.used(Resource::MemoryBytes), bytes);
        let step = test.report(&[a], true, &[]);
        test.finish(step, &[a]);
    }
}

/// An abandoned getter or an unpolled resume releases the current list.
/// Under both presets it refunds all temporary storage, with no fuel refund.
#[test]
fn release_before_poll() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Test::new(&policy);
        let a = test.text("a");
        for poll in [false, true] {
            let step = test.length(2.0);
            let token = test.read(step, 0);
            let bytes = test.budget.used(Resource::MemoryBytes);
            let fuel = test.budget.used(Resource::Fuel);
            let step = test.next(token, Ok(a));
            let token = test.read(step, 1);
            assert!(test.heap.has_work());
            if poll {
                drop(resume(
                    &Local,
                    &mut test.budget,
                    &mut test.heap,
                    token,
                    Ok(a),
                ));
            } else {
                token.abandon(&mut test.budget, &mut test.heap).unwrap();
            }
            assert!(!test.heap.has_work());
            assert_eq!(test.budget.used(Resource::MemoryBytes), bytes);
            assert!(test.budget.used(Resource::Fuel) > fuel);
        }
    }
}
