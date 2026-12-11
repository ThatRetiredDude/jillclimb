#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_sort::{Resume, begin, resume};
use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
type Step = CallStep<Resume>;

struct Fixture {
    heap: Heap<Local>,
    integers: BigInts<Local>,
    budget: Budget,
    registers: Vec<Value>,
    receiver: ObjectId,
    function: ObjectId,
}

impl Fixture {
    fn new(length: u32) -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 30, 64)).unwrap();
        let function = heap.intrinsic(Intrinsic::Object).unwrap();
        let receiver = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length,
                    writable: true,
                },
                None,
            )
            .unwrap();
        Self {
            heap,
            integers: BigInts::new(),
            budget,
            registers: Vec::new(),
            receiver,
            function,
        }
    }

    fn object(&mut self, prototype: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, prototype)
            .unwrap()
    }

    fn property(&mut self, obj: ObjectId, name: &str, desc: Descriptor) {
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    obj,
                    PropertyKey::String(key),
                    desc.into()
                )
                .unwrap()
        );
    }

    fn accessor(&self) -> Descriptor {
        Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(self.function),
                set: Some(self.function),
            },
        }
    }

    fn primitive(&mut self) -> Value {
        let obj = self.object(None);
        let key = self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        let desc = Descriptor::data(Value::Object(self.function));
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    obj,
                    PropertyKey::Symbol(key),
                    desc.into()
                )
                .unwrap()
        );
        Value::Object(obj)
    }

    fn write(&mut self, i: usize, value: Value) {
        self.property(self.receiver, &i.to_string(), Descriptor::data(value));
    }

    fn own(&mut self, obj: ObjectId, i: usize) -> Option<Value> {
        let name: Vec<_> = i.to_string().encode_utf16().collect();
        let desc = self
            .heap
            .own_units(&Local, &mut self.budget, obj, &name)
            .unwrap()?;
        let Kind::Data { value, .. } = desc.kind else {
            panic!("expected data")
        };
        Some(value)
    }

    fn start(&mut self, method: ArrayMethod, args: &[Value]) -> WorkStep<Resume> {
        self.registers.clear();
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver: Value::Object(self.receiver),
                new_target: None,
                args,
            },
        ))
        .unwrap()
    }

    fn step(&mut self, step: WorkStep<Resume>) -> Step {
        let WorkStep::Prepare {
            slots,
            resume: next,
        } = step
        else {
            let WorkStep::Run(step) = step else { panic!() };
            return step;
        };
        assert!(self.registers.is_empty());
        self.registers.resize(slots, Value::Undefined);
        let step = ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &self.integers,
            &mut self.registers,
            next,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let WorkStep::Run(step) = step else {
            panic!("second preparation")
        };
        step
    }

    fn run(&mut self, method: ArrayMethod, args: &[Value]) -> Step {
        let step = self.start(method, args);
        self.step(step)
    }

    fn reply(&mut self, next: Resume, result: Result<Value, Value>) -> Step {
        let step = ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &self.integers,
            &mut self.registers,
            next,
            result,
        ))
        .unwrap();
        self.step(step)
    }

    fn request(&self, step: Step, this: Value, params: &[Value]) -> Resume {
        let Step::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.function);
        assert_eq!(receiver, this);
        assert_eq!(args.as_ref(), params);
        resume
    }

    fn hint(&self, step: Step, obj: Value, hint: &str) -> Resume {
        let Step::Call { args, .. } = step else {
            panic!("{step:?}")
        };
        let [Value::String(s)] = args.as_ref() else {
            panic!("missing hint")
        };
        assert_eq!(
            self.heap.string(*s).unwrap(),
            hint.encode_utf16().collect::<Vec<_>>()
        );
        self.request(step, obj, args.as_ref())
    }
}

fn done(step: Step) -> BuiltinStep {
    let Step::Complete(result) = step else {
        panic!("{step:?}")
    };
    result
}

/// Default comparisons use lexicographic order. Sort moves holes beyond
/// undefined values, while toSorted makes a dense, species-independent copy.
#[test]
fn sparse_and_dense() {
    use Value::{Number as N, Undefined as U};
    for method in [ArrayMethod::Sort, ArrayMethod::ToSorted] {
        let mut test = Fixture::new(7);
        let src = test.receiver;
        let input = [
            Some(N(2.0)),
            Some(N(10.0)),
            None,
            Some(U),
            Some(N(1.0)),
            None,
            None,
        ];
        for (i, item) in input.iter().enumerate() {
            if let Some(value) = item {
                test.write(i, *value);
            }
        }
        test.property(src, "constructor", test.accessor());
        let BuiltinStep::Return(Value::Object(output)) = done(test.run(method, &[])) else {
            panic!()
        };
        let copy = method == ArrayMethod::ToSorted;
        assert_eq!(output != src, copy);
        if copy {
            assert_eq!(
                test.heap.prototype(output).unwrap(),
                Some(test.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
            );
            for (i, original) in input.into_iter().enumerate() {
                assert_eq!(test.own(src, i), original);
            }
        }
        let tail = if copy { Some(U) } else { None };
        let expected = [
            Some(N(1.0)),
            Some(N(10.0)),
            Some(N(2.0)),
            Some(U),
            tail,
            tail,
            tail,
        ];
        for (i, want) in expected.into_iter().enumerate() {
            assert_eq!(test.own(output, i), want);
        }
    }
}

/// Length and inherited reads precede comparisons. A comparator result
/// uses the number hint and an inherited setter sees the original receiver.
#[test]
fn live_accessors() {
    use Value::Number as N;
    let mut test = Fixture::new(0);
    let parent = test.object(None);
    test.receiver = test.object(Some(parent));
    let src = test.receiver;
    let receiver = Value::Object(src);
    test.property(parent, "length", test.accessor());
    test.property(parent, "0", test.accessor());
    let compare = test.function;
    let result = test.primitive();
    let step = test.run(ArrayMethod::Sort, &[Value::Object(compare)]);
    let next = test.request(step, receiver, &[]);
    assert!(test.registers.is_empty());
    let step = test.reply(next, Ok(N(3.0)));
    let next = test.request(step, receiver, &[]);
    assert_eq!(test.registers.len(), 6);
    // A read is live, even after the initial length was captured.
    test.write(2, N(1.0));
    let step = test.reply(next, Ok(N(2.0)));
    let next = test.request(step, Value::Undefined, &[N(1.0), N(2.0)]);
    let step = test.reply(next, Ok(result));
    let next = test.hint(step, result, "number");
    let step = test.reply(next, Ok(N(-1.0)));
    let next = test.request(step, receiver, &[N(1.0)]);
    assert_eq!(test.own(src, 1), None);
    assert_eq!(test.own(src, 2), Some(N(1.0)));
    assert_eq!(
        done(test.reply(next, Ok(Value::Null))),
        BuiltinStep::Return(receiver)
    );
    assert_eq!(test.own(src, 0), None);
    assert_eq!(test.own(src, 1), Some(N(2.0)));
    assert_eq!(test.own(src, 2), None);
}

/// Default sort asks each object for a string and stops at the first
/// failed conversion. An equal key retains its relative order.
#[test]
fn object_keys() {
    let mut test = Fixture::new(2);
    let src = test.receiver;
    let a = test.primitive();
    let b = test.primitive();
    test.write(0, a);
    test.write(1, b);
    let step = test.run(ArrayMethod::Sort, &[]);
    let next = test.hint(step, a, "string");
    let sym = Value::Symbol(test.heap.well_known(WellKnownSymbol::Species).unwrap());
    assert_eq!(done(test.reply(next, Ok(sym))), TYPE_ERROR);
    let step = test.run(ArrayMethod::Sort, &[]);
    let next = test.hint(step, a, "string");
    let step = test.reply(next, Ok(Value::Number(1.0)));
    let next = test.hint(step, b, "string");
    let one = test.heap.intern_str(&Local, &mut test.budget, "1").unwrap();
    assert_eq!(
        done(test.reply(next, Ok(Value::String(one)))),
        BuiltinStep::Return(Value::Object(src))
    );
    assert_eq!(test.own(src, 0), Some(a));
    assert_eq!(test.own(src, 1), Some(b));
}

/// Reject invalid comparators before reading length, reject oversized
/// copies before indexed reads, and verify the whole work window on resume.
#[test]
fn invalid_inputs() {
    let mut test = Fixture::new(0);
    let empty = test.receiver;
    assert_eq!(
        done(test.run(ArrayMethod::Sort, &[])),
        BuiltinStep::Return(Value::Object(empty))
    );
    test.receiver = test.object(None);
    test.property(test.receiver, "length", test.accessor());
    test.property(test.receiver, "0", test.accessor());
    assert_eq!(
        done(test.run(ArrayMethod::ToSorted, &[Value::Null])),
        TYPE_ERROR
    );
    let step = test.run(ArrayMethod::ToSorted, &[]);
    let next = test.request(step, Value::Object(test.receiver), &[]);
    assert_eq!(
        done(test.reply(next, Ok(Value::Number(4_294_967_296.0)))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    test.receiver = empty;
    test.write(1, Value::Null);
    let WorkStep::Prepare {
        slots,
        resume: next,
    } = test.start(ArrayMethod::Sort, &[])
    else {
        panic!()
    };
    for count in [slots - 1, slots + 1] {
        let mut values = vec![Value::Undefined; count];
        assert!(matches!(
            ready(resume(
                &Local,
                &mut test.budget,
                &mut test.heap,
                &test.integers,
                &mut values,
                next,
                Ok(Value::Undefined)
            )),
            Err(Fault::Capacity)
        ));
    }
    assert_eq!(test.own(empty, 0), None);
}

/// Undefined never reaches a comparator. NaN compares equal, and a
/// thrown comparison propagates before the first write.
#[test]
fn abrupt_comparison() {
    use Value::{Number as N, Undefined as U};
    let mut test = Fixture::new(3);
    let src = test.receiver;
    test.write(0, U);
    test.write(1, N(2.0));
    test.write(2, N(1.0));
    let compare = [Value::Object(test.function)];
    let step = test.run(ArrayMethod::Sort, &compare);
    let next = test.request(step, U, &[N(1.0), N(2.0)]);
    assert_eq!(
        done(test.reply(next, Err(N(7.0)))),
        BuiltinStep::Throw(N(7.0))
    );
    assert_eq!(test.own(src, 0), Some(U));
    let step = test.run(ArrayMethod::Sort, &compare);
    let next = test.request(step, U, &[N(1.0), N(2.0)]);
    assert_eq!(
        done(test.reply(next, Ok(N(f64::NAN)))),
        BuiltinStep::Return(Value::Object(src))
    );
    for (i, want) in [N(2.0), N(1.0), U].into_iter().enumerate() {
        assert_eq!(test.own(src, i), Some(want));
    }
}

/// A trailing non-configurable property causes a `TypeError` after
/// previous ordered writes remain visible to guest code.
#[test]
fn blocked_delete() {
    let mut test = Fixture::new(3);
    let src = test.receiver;
    let mut desc = Descriptor::data(Value::Null);
    desc.configurable = false;
    test.property(src, "2", desc);
    assert_eq!(done(test.run(ArrayMethod::Sort, &[])), TYPE_ERROR);
    assert_eq!(test.own(src, 0), Some(Value::Null));
    assert_eq!(test.own(src, 1), None);
    assert_eq!(test.own(src, 2), Some(Value::Null));
}

/// Decimal spellings used for comparison do not become permanent
/// strings, including when a primitive hook supplies a `BigInt`.
#[test]
fn bigint_spelling() {
    let mut test = Fixture::new(2);
    let src = test.receiver;
    let a =
        Value::BigInt(ready(test.integers.intern_i128(&Local, &mut test.budget, 99991)).unwrap());
    let b = Value::BigInt(
        ready(
            test.integers
                .intern_i128(&Local, &mut test.budget, i128::MAX),
        )
        .unwrap(),
    );
    let obj = test.primitive();
    test.write(0, a);
    test.write(1, obj);
    let step = test.run(ArrayMethod::Sort, &[]);
    let next = test.hint(step, obj, "string");
    assert_eq!(
        done(test.reply(next, Ok(b))),
        BuiltinStep::Return(Value::Object(src))
    );
    assert_eq!(test.own(src, 0), Some(obj));
    assert_eq!(test.own(src, 1), Some(a));
    for text in ["99991".to_owned(), i128::MAX.to_string()] {
        let units: Vec<u16> = text.encode_utf16().collect();
        assert!(
            test.heap
                .find(&Local, &mut test.budget, &units)
                .unwrap()
                .is_none()
        );
    }
}
