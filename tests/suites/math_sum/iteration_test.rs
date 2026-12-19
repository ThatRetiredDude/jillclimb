#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_math_sum::Resume;
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    close: ObjectId,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 16, 64)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        for name in [
            Intrinsic::ObjectPrototype,
            Intrinsic::ArrayPrototype,
            Intrinsic::ArrayIteratorPrototype,
        ] {
            let id = heap
                .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            heap.install_intrinsic(name, id).unwrap();
        }
        let symbol = heap
            .create_well_known(&Local, &mut budget, WellKnownSymbol::Iterator)
            .unwrap();
        let next = heap.intern_str(&Local, &mut budget, "next").unwrap();
        let ret = heap.intern_str(&Local, &mut budget, "return").unwrap();
        let mut install = |name, key, method| {
            let kind = ObjectKind::Builtin(Builtin::Array(method));
            let id = heap.create_object(&Local, &mut budget, kind, None).unwrap();
            let proto = heap.intrinsic(name).unwrap();
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    proto,
                    key,
                    Descriptor::data(Value::Object(id)).into()
                )
                .unwrap()
            );
            id
        };
        install(
            Intrinsic::ArrayPrototype,
            PropertyKey::Symbol(symbol),
            ArrayMethod::Values,
        );
        install(
            Intrinsic::ArrayIteratorPrototype,
            PropertyKey::String(next),
            ArrayMethod::Next,
        );
        let close = install(
            Intrinsic::ArrayIteratorPrototype,
            PropertyKey::String(ret),
            ArrayMethod::Keys,
        );
        Self {
            heap,
            budget,
            close,
        }
    }

    fn start(&mut self, registers: &mut Vec<Value>, items: &[Value]) -> CallStep<Resume> {
        let (slots, units) = jillclimb_array_like::list_capacity(items.len()).unwrap();
        ready(self.heap.reserve(&Local, &mut self.budget, slots, units)).unwrap();
        let array =
            jillclimb_array_like::array_from_list(&Local, &mut self.budget, &mut self.heap, items)
                .unwrap();
        let args = [Value::Object(array)];
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &args,
        };
        let step = ready(jillclimb_math_sum::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            call,
        ))
        .unwrap();
        self.run(registers, running(step), ArrayMethod::Values)
    }

    fn run(
        &mut self,
        registers: &mut Vec<Value>,
        step: CallStep<Resume>,
        expected: ArrayMethod,
    ) -> CallStep<Resume> {
        let step = self.invoke(registers, step, expected);
        let WorkStep::Prepare { slots, resume } = step else {
            return running(step);
        };
        assert!(registers.is_empty());
        registers.resize(slots, Value::Undefined);
        running(
            jillclimb_math_sum::resume(
                &Local,
                &mut self.budget,
                &self.heap,
                registers,
                resume,
                Ok(Value::Undefined),
            )
            .unwrap(),
        )
    }

    fn invoke(
        &mut self,
        registers: &mut [Value],
        step: CallStep<Resume>,
        expected: ArrayMethod,
    ) -> WorkStep<Resume> {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected callback, got {step:?}")
        };
        let ObjectKind::Builtin(Builtin::Array(method)) = self.heap.kind(callee).unwrap() else {
            panic!()
        };
        assert_eq!(expected, method);
        assert!(args.as_ref().is_empty());
        let call = Call {
            receiver,
            new_target: None,
            args: args.as_ref(),
        };
        let step = ready(jillclimb_array_iterator::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap();
        let CallStep::Complete(BuiltinStep::Return(result)) = step else {
            panic!()
        };
        jillclimb_math_sum::resume(
            &Local,
            &mut self.budget,
            &self.heap,
            registers,
            resume,
            Ok(result),
        )
        .unwrap()
    }
}

/// Each suspended invocation retains its own exact sum. Two actual
/// array iterators can advance in the same realm without mixing state.
#[test]
fn interleaved_sums() {
    let mut r = Realm::new();
    let mut outer = Vec::new();
    let tiny = f64::from_bits(1);
    let step = r.start(&mut outer, &[f64::MAX, tiny, -f64::MAX].map(Value::Number));
    let mut step = r.run(&mut outer, step, ArrayMethod::Next);
    let mut inner = Vec::new();
    let nested = r.start(&mut inner, &[Value::Number(24.0)]);
    let nested = r.run(&mut inner, nested, ArrayMethod::Next);
    let nested = r.run(&mut inner, nested, ArrayMethod::Next);
    assert_eq!(complete(nested), BuiltinStep::Return(Value::Number(24.0)));
    for _ in 0..3 {
        step = r.run(&mut outer, step, ArrayMethod::Next);
    }
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(tiny)));
}

/// Non-Numbers close the iterator even after NaN, with the original
/// `TypeError` taking precedence over a throw from the return method.
#[test]
fn consumer_failure() {
    let mut r = Realm::new();
    let mut sum = Vec::new();
    let step = r.start(
        &mut sum,
        &[Value::Number(f64::NAN), Value::Null, Value::Number(3.0)],
    );
    let step = r.run(&mut sum, step, ArrayMethod::Next);
    let step = r.run(&mut sum, step, ArrayMethod::Next);
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!()
    };
    assert_eq!(callee, r.close);
    assert!(args.as_ref().is_empty());
    let step = jillclimb_math_sum::resume(
        &Local,
        &mut r.budget,
        &r.heap,
        &mut sum,
        resume,
        Err(receiver),
    )
    .unwrap();
    assert_eq!(complete(running(step)), BuiltinStep::Error(ErrorKind::Type));
}

/// Rejecting the first element closes the iterator without allocating scratch.
#[test]
fn first_element_failure() {
    let mut r = Realm::new();
    let mut sum = Vec::new();
    let step = r.start(&mut sum, &[Value::Null]);
    let CallStep::Call {
        callee,
        receiver,
        resume,
        ..
    } = r.run(&mut sum, step, ArrayMethod::Next)
    else {
        panic!()
    };
    assert!(sum.is_empty());
    assert_eq!(callee, r.close);
    let step = jillclimb_math_sum::resume(
        &Local,
        &mut r.budget,
        &r.heap,
        &mut sum,
        resume,
        Err(receiver),
    )
    .unwrap();
    assert_eq!(complete(running(step)), BuiltinStep::Error(ErrorKind::Type));
}

/// Abrupt iterator steps propagate without closing. Terminal budget
/// failure bypasses guest processing, even during a pending throw.
#[test]
fn iterator_failure() {
    let mut r = Realm::new();
    let mut sum = Vec::new();
    let CallStep::Call {
        receiver, resume, ..
    } = r.start(&mut sum, &[])
    else {
        panic!()
    };
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(r.budget.used(Resource::Fuel)));
    let mut bounded = Realm::with_policy(&policy);
    let CallStep::Call {
        receiver: value,
        resume: next,
        ..
    } = bounded.start(&mut sum, &[])
    else {
        panic!()
    };
    let limited = jillclimb_math_sum::resume(
        &Local,
        &mut bounded.budget,
        &bounded.heap,
        &mut sum,
        next,
        Err(value),
    );
    assert!(matches!(limited, Err(Fault::Exhausted(Resource::Fuel))));
    let step = jillclimb_math_sum::resume(
        &Local,
        &mut r.budget,
        &r.heap,
        &mut sum,
        resume,
        Err(receiver),
    )
    .unwrap();
    assert_eq!(complete(running(step)), BuiltinStep::Throw(receiver));
}

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(step) = step else {
        panic!("expected completion, got {step:?}")
    };
    step
}

/// Empty input allocates no scratch and still returns negative zero.
#[test]
fn empty_sum() {
    let mut r = Realm::new();
    let mut registers = Vec::new();
    let step = r.start(&mut registers, &[]);
    let step = r.run(&mut registers, step, ArrayMethod::Next);
    let BuiltinStep::Return(Value::Number(n)) = complete(step) else {
        panic!()
    };
    assert_eq!(n.to_bits(), (-0.0_f64).to_bits());
    assert!(registers.is_empty());
}

/// Mismatched scratch windows and malformed stored digits cannot
/// influence a guest result. All new digits are initialized before use.
#[test]
fn malformed_scratch() {
    let mut r = Realm::new();
    let mut registers = Vec::new();
    let step = r.start(&mut registers, &[Value::Number(1.0)]);
    let WorkStep::Prepare { slots, resume } = r.invoke(&mut registers, step, ArrayMethod::Next)
    else {
        panic!()
    };
    for len in [0, slots - 1, slots + 1] {
        registers.resize(len, Value::Null);
        assert!(matches!(
            jillclimb_math_sum::resume(
                &Local,
                &mut r.budget,
                &r.heap,
                &mut registers,
                resume,
                Ok(Value::Undefined)
            ),
            Err(Fault::Capacity)
        ));
        assert!(registers.iter().all(|v| *v == Value::Null));
    }
    registers.resize(slots, Value::Null);
    let next = running(
        jillclimb_math_sum::resume(
            &Local,
            &mut r.budget,
            &r.heap,
            &mut registers,
            resume,
            Ok(Value::Undefined),
        )
        .unwrap(),
    );
    assert!(registers.iter().all(|v| matches!(v, Value::Number(_))));
    let CallStep::Call {
        receiver, resume, ..
    } = next
    else {
        panic!()
    };
    let call = Call {
        receiver,
        new_target: None,
        args: &[],
    };
    let CallStep::Complete(BuiltinStep::Return(done)) = ready(jillclimb_array_iterator::begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        ArrayMethod::Next,
        call,
    ))
    .unwrap() else {
        panic!()
    };
    // An already accumulated sum still requires the entire window on resume.
    for len in [0, slots - 1, slots + 1] {
        let mut wrong = registers.clone();
        wrong.resize(len, Value::Null);
        assert!(matches!(
            jillclimb_math_sum::resume(
                &Local,
                &mut r.budget,
                &r.heap,
                &mut wrong,
                resume,
                Ok(done)
            ),
            Err(Fault::Capacity)
        ));
    }
    for bad in [
        Value::Undefined,
        Value::Number(-1.0),
        Value::Number(-0.0),
        Value::Number(f64::NAN),
        Value::Number(1.5),
        Value::Number(4_294_967_296.0),
    ] {
        *registers.last_mut().unwrap() = bad;
        assert!(matches!(
            jillclimb_math_sum::resume(
                &Local,
                &mut r.budget,
                &r.heap,
                &mut registers,
                resume,
                Ok(done)
            ),
            Err(Fault::InvalidState)
        ));
    }
}

fn running(step: WorkStep<Resume>) -> CallStep<Resume> {
    let WorkStep::Run(step) = step else {
        panic!("unexpected scratch allocation")
    };
    step
}

/// A foreign heap with matching iterator slots cannot accept the first write.
#[test]
fn prepared_sum_stays_with_its_iterator() {
    let mut r = Realm::new();
    let mut other = Realm::new();
    let mut registers = Vec::new();
    let step = r.start(&mut registers, &[Value::Number(1.0)]);
    let foreign_step = other.start(&mut registers, &[Value::Number(2.0)]);
    let WorkStep::Prepare { slots, resume } = r.invoke(&mut registers, step, ArrayMethod::Next)
    else {
        panic!()
    };
    let WorkStep::Prepare { .. } = other.invoke(&mut registers, foreign_step, ArrayMethod::Next)
    else {
        panic!()
    };
    registers.resize(slots, Value::Null);
    let fuel = other.budget.used(Resource::Fuel);
    for heap in [&other.heap, &r.heap] {
        let moved = jillclimb_math_sum::resume(
            &Local,
            &mut other.budget,
            heap,
            &mut registers,
            resume,
            Ok(Value::Undefined),
        );
        assert!(matches!(moved, Err(Fault::InvalidState)), "{moved:?}");
        assert_eq!(other.budget.used(Resource::Fuel), fuel);
        assert!(registers.iter().all(|v| *v == Value::Null));
    }
    let step = running(
        jillclimb_math_sum::resume(
            &Local,
            &mut r.budget,
            &r.heap,
            &mut registers,
            resume,
            Ok(Value::Undefined),
        )
        .unwrap(),
    );
    let done = r.run(&mut registers, step, ArrayMethod::Next);
    assert_eq!(complete(done), BuiltinStep::Return(Value::Number(1.0)));
}
