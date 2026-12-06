//! Observation order and errors across guest calls in property definition.
#![cfg(test)]
#![forbid(unsafe_code)]

use call::BuiltinStep::{Error, Return, Throw};
use call::{BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind, Partial};
use property_definition::Resume;
use value::{ObjectId, PropertyKey, Value};

const TRUE: BuiltinStep = Return(Value::Boolean(true));

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
    array: ObjectId,
    length: PropertyKey,
    argument: ObjectId,
    function: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 10, 40)).unwrap();
        let array = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length: 7,
                    writable: true,
                },
                None,
            )
            .unwrap();
        let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
        let argument = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let function = heap.intrinsic(Intrinsic::Number).unwrap();
        let mut realm = Self {
            budget,
            heap,
            array,
            length,
            argument,
            function,
        };
        realm.set_conversion(function);
        realm
    }

    fn set_conversion(&mut self, callee: ObjectId) {
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        let descriptor = Descriptor::data(Value::Object(callee)).into();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, self.argument, key, descriptor)
                .unwrap()
        );
    }

    fn length(&self) -> u32 {
        let ObjectKind::Array { length, .. } = self.heap.kind(self.array).unwrap() else {
            panic!("lost array");
        };
        length
    }

    fn call(&self, step: CallStep<Resume>, expected: ObjectId) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected numeric conversion, got {step:?}");
        };
        assert_eq!(callee, expected);
        assert_eq!(receiver, Value::Object(self.argument));
        let [Value::String(hint)] = args.as_ref() else {
            panic!("expected hint");
        };
        assert_eq!(self.heap.string(*hint).unwrap(), b"number".map(u16::from));
        resume
    }

    fn start(&mut self) -> Resume {
        let update = Partial::value(Value::Object(self.argument));
        let step = ready(property_definition::partial(
            &Local,
            &mut self.budget,
            &mut self.heap,
            self.array,
            self.length,
            update,
        ))
        .unwrap();
        self.call(step, self.function)
    }

    fn resume(&mut self, next: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(property_definition::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }
}

fn finish(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("unexpected call {step:?}");
    };
    result
}

/// `ArraySetLength` converts the original value twice. Only the second
/// Number must equal the first result's unsigned 32-bit conversion.
#[test]
fn independent_numeric_conversions() {
    let mut realm = Realm::new();
    for (first, second, expected, length) in [
        (4_294_967_299.0, 3.0, TRUE, 3),
        (1.2, 1.0, TRUE, 1),
        (f64::NAN, -0.0, TRUE, 0),
        (-1.0, f64::from(u32::MAX), TRUE, u32::MAX),
        (2.0, 2.1, Error(ErrorKind::Range), u32::MAX),
        (0.0, f64::NAN, Error(ErrorKind::Range), u32::MAX),
    ] {
        let before = realm.length();
        let next = realm.start();
        let step = realm.resume(next, Ok(Value::Number(first)));
        let next = realm.call(step, realm.function);
        assert_eq!(realm.length(), before);
        assert_eq!(
            finish(realm.resume(next, Ok(Value::Number(second)))),
            expected
        );
        assert_eq!(realm.length(), length);
    }
}

/// Re-read the conversion hook and inspect the current property only
/// after both calls. An exception cannot publish the proposed value.
#[test]
fn reentrant_effects() {
    let mut realm = Realm::new();
    let next = realm.start();
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        finish(realm.resume(next, Ok(symbol))),
        Error(ErrorKind::Type)
    );
    let next = realm.start();
    assert_eq!(finish(realm.resume(next, Err(symbol))), Throw(symbol));
    let next = realm.start();
    let changed = realm.heap.intrinsic(Intrinsic::Boolean).unwrap();
    realm.set_conversion(changed);
    let step = realm.resume(next, Ok(Value::Number(2.0)));
    let next = realm.call(step, changed);
    let descriptor = Descriptor {
        enumerable: false,
        configurable: false,
        kind: Kind::Data {
            value: Value::Number(7.0),
            writable: false,
        },
    };
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                realm.array,
                realm.length,
                descriptor.into()
            )
            .unwrap()
    );
    assert_eq!(
        finish(realm.resume(next, Ok(Value::Number(2.0)))),
        Return(Value::Boolean(false))
    );
    assert_eq!(realm.length(), 7);
}

/// A descriptor getter can supply an object-valued length. The array
/// remains untouched if a getter or either conversion throws.
#[test]
fn descriptor_then_length() {
    let mut realm = Realm::new();
    let attrs = realm
        .heap
        .create_object(&Local, &mut realm.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(
        realm
            .heap
            .intern_str(&Local, &mut realm.budget, "value")
            .unwrap(),
    );
    let descriptor = Descriptor {
        enumerable: true,
        configurable: true,
        kind: Kind::Accessor {
            get: Some(realm.function),
            set: None,
        },
    };
    assert!(
        realm
            .heap
            .define(&Local, &mut realm.budget, attrs, key, descriptor.into())
            .unwrap()
    );
    for throw_at in 0..=3 {
        let mut step = ready(property_definition::define(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            realm.array,
            realm.length,
            Value::Object(attrs),
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            ..
        } = step
        else {
            panic!("missing descriptor getter");
        };
        assert_eq!(callee, realm.function);
        assert_eq!(receiver, Value::Object(attrs));
        assert!(args.as_ref().is_empty());
        let replies = [
            Value::Object(realm.argument),
            Value::Number(2.0),
            Value::Number(2.0),
        ];
        for (index, reply) in replies.into_iter().enumerate() {
            let CallStep::Call { resume, .. } = step else {
                panic!("missing callback {index}");
            };
            assert_eq!(realm.length(), 7);
            if index == throw_at {
                step = realm.resume(resume, Err(Value::Null));
                break;
            }
            step = realm.resume(resume, Ok(reply));
        }
        if throw_at == 3 {
            assert_eq!(finish(step), TRUE);
            assert_eq!(realm.length(), 2);
        } else {
            assert_eq!(finish(step), Throw(Value::Null));
            assert_eq!(realm.length(), 7);
        }
    }
}

/// Resuming a guest conversion cannot replenish exhausted fuel, convert a
/// terminal failure into a guest exception or mutate the array.
#[test]
fn exhausted_resume() {
    let mut realm = Realm::new();
    let next = realm.start();
    let step = realm.resume(next, Ok(Value::Number(2.0)));
    let next = realm.call(step, realm.function);
    let Limit::Finite(limit) = realm.budget.policy().limit(Resource::Fuel) else {
        panic!("expected a finite default");
    };
    let remaining = limit
        .checked_sub(realm.budget.used(Resource::Fuel))
        .unwrap();
    realm
        .budget
        .charge(&Local, Resource::Fuel, remaining)
        .unwrap();
    for reply in [Err(Value::Null), Ok(Value::Number(2.0))] {
        let result = ready(property_definition::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            next,
            reply,
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
    }
    assert_eq!(realm.length(), 7);
}
