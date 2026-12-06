//! Exercise factory reservations and guest callback transitions.
#![forbid(unsafe_code)]
#![cfg(test)]

use array_from::{Factory, Operation};
use call::{Arguments, BuiltinStep, Call, CallStep};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Intrinsic};
use policy::{Budget, Fault, Limit, Policy, Resource};
use value::Value;

/// Fuel exhaustion anywhere before a custom constructor call cannot
/// leave an unreachable primitive wrapper in guest storage.
#[test]
fn interrupted_length_read() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let ctor = heap.intrinsic(Intrinsic::Object).unwrap();
        let call = Call {
            receiver: Value::Object(ctor),
            new_target: None,
            args: &[Value::Number(9.0)],
        };
        let slots = heap.slot_count().unwrap();
        let mut base = Budget::new(&policy);
        let mut factory =
            Factory::new(
                &Local,
                &mut base,
                &mut heap,
                call,
                |_, _, id| Ok(id == ctor),
            );
        assert!(
            matches!(ready(factory.begin(ArrayMethod::From)).unwrap(),CallStep::Forward{callee,..} if callee==ctor)
        );
        let fuel = base.used(Resource::Fuel);
        assert!(fuel > 0);
        assert_eq!(heap.slot_count().unwrap(), slots);
        for cut in 0..=fuel {
            policy.set(Resource::Fuel, Limit::Finite(cut));
            let mut budget = Budget::new(&policy);
            let mut factory = Factory::new(&Local, &mut budget, &mut heap, call, |_, _, id| {
                Ok(id == ctor)
            });
            let result = ready(factory.begin(ArrayMethod::From));
            if cut == fuel {
                assert!(matches!(result,Ok(CallStep::Forward{callee,..}) if callee==ctor));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            }
            assert_eq!(heap.slot_count().unwrap(), slots, "fuel {cut}");
        }
    }
}

/// The indexed async path awaits the item and the mapper separately.
/// Rejections bypass the remaining operations.
#[test]
fn indexed_awaits() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Number(9.0)],
    };
    let mut factory = Factory::new(&Local, &mut budget, &mut heap, call, |_, _, _| Ok(false));
    let CallStep::Complete(BuiltinStep::Return(items)) =
        ready(factory.begin(ArrayMethod::Of)).unwrap()
    else {
        panic!("expected source");
    };
    let mapper = heap.intrinsic(Intrinsic::Object).unwrap();
    let args = [items, Value::Object(mapper), Value::Null];
    let call = Call {
        args: &args,
        ..call
    };
    let mut factory = Factory::new(&Local, &mut budget, &mut heap, call, |_, _, _| Ok(false));
    let Operation::Await(Value::Number(9.0), next) = ready(factory.start_async(None)).unwrap()
    else {
        panic!("expected item await");
    };
    let Operation::Run(CallStep::Call {
        callee,
        receiver: Value::Null,
        args: Arguments::Two([Value::Number(3.0), Value::Number(0.0)]),
        resume,
    }) = ready(factory.proceed(next, Ok(Value::Number(3.0)))).unwrap()
    else {
        panic!("expected mapper");
    };
    assert_eq!(callee, mapper);
    let Operation::Await(Value::Number(4.0), next) =
        ready(factory.proceed(resume, Ok(Value::Number(4.0)))).unwrap()
    else {
        panic!("expected mapper await");
    };
    assert!(matches!(
        ready(factory.proceed(next, Err(Value::Null))).unwrap(),
        Operation::Run(CallStep::Complete(BuiltinStep::Throw(Value::Null)))
    ));
}
