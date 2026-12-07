//! Exercise factory reservations and guest callback transitions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_from::{Factory, Operation};
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::Value;

/// Fuel exhaustion anywhere before a custom constructor call cannot
/// leave an unreachable primitive wrapper in guest storage.
#[test]
fn interrupted_length_read() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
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
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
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

/// Get, define and length requests preserve receiver identity. False
/// results reject strict writes and must never advance the factory.
#[test]
fn intercepted_indexed_factory() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let ctor = heap.intrinsic(Intrinsic::Object).unwrap();
        let get = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
        let define = heap.intrinsic(Intrinsic::ReflectDefineProperty).unwrap();
        let set = heap.intrinsic(Intrinsic::ReflectSet).unwrap();
        let iter = Value::Symbol(heap.well_known(WellKnownSymbol::Iterator).unwrap());
        let length = Value::String(
            heap.find(&Local, &mut budget, &b"length".map(u16::from))
                .unwrap()
                .unwrap(),
        );
        let index = Value::String(
            heap.find(&Local, &mut budget, &b"0".map(u16::from))
                .unwrap()
                .unwrap(),
        );
        ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let proxy = Value::Object(
            heap.create_object(
                &Local,
                &mut budget,
                ObjectKind::Proxy {
                    kind: ProxyKind::Object,
                    slots: Some(ProxySlots {
                        target: ctor,
                        handler: ctor,
                    }),
                },
                None,
            )
            .unwrap(),
        );
        let call = Call {
            receiver: Value::Object(ctor),
            new_target: None,
            args: &[proxy],
        };
        let mut factory = Factory::new(&Local, &mut budget, &mut heap, call, |_, _, id| {
            Ok(id == ctor)
        });
        let read = |step, key| {
            let CallStep::Call {
                callee,
                args: Arguments::Three(actual),
                resume,
                ..
            } = step
            else {
                panic!("expected intercepted get")
            };
            assert_eq!(callee, get);
            assert_eq!(actual, [proxy, key, proxy]);
            resume
        };
        let method = read(ready(factory.begin(ArrayMethod::From)).unwrap(), iter);
        let extent = read(
            ready(factory.resume(method, Ok(Value::Null))).unwrap(),
            length,
        );
        let CallStep::Forward { callee, resume, .. } =
            ready(factory.resume(extent, Ok(Value::Number(1.0)))).unwrap()
        else {
            panic!("expected constructor")
        };
        assert_eq!(callee, ctor);
        let entry = read(ready(factory.resume(resume, Ok(proxy))).unwrap(), index);
        let CallStep::Call {
            callee,
            args: Arguments::Three([target, key, Value::Object(_)]),
            resume,
            ..
        } = ready(factory.resume(entry, Ok(Value::Null))).unwrap()
        else {
            panic!("expected definition")
        };
        assert_eq!((callee, target, key), (define, proxy, index));
        assert!(matches!(
            ready(factory.resume(resume, Ok(Value::Boolean(false)))).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
        let CallStep::Call {
            callee,
            args: Arguments::Four(actual),
            resume,
            ..
        } = ready(factory.resume(resume, Ok(Value::Boolean(true)))).unwrap()
        else {
            panic!("expected length set")
        };
        assert_eq!(callee, set);
        assert_eq!(actual, [proxy, length, Value::Number(1.0), proxy]);
        assert!(matches!(
            ready(factory.resume(resume, Ok(Value::Boolean(false)))).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
        assert!(
            matches!(ready(factory.resume(resume,Ok(Value::Boolean(true)))).unwrap(),
            CallStep::Complete(BuiltinStep::Return(v)) if v==proxy)
        );
    }
}
