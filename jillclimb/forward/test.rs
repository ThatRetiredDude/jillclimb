#![forbid(unsafe_code)]
#![cfg(test)]

use call::{BuiltinStep, Call, CallStep, ErrorKind, Source};
use forward::Resume;
use heap::ObjectKind;
use heap_test_host::{Local, ready};
use intrinsic::{FunctionMethod, Intrinsic};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

fn done<R>(step: CallStep<R>) -> BuiltinStep
where
    R: Copy,
{
    let CallStep::Complete(result) = step else {
        panic!("unexpected callback");
    };
    result
}

fn getter(step: CallStep<Resume>, expected: ObjectId, object: ObjectId) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("expected callback: {step:?}");
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, Value::Object(object));
    assert!(args.as_ref().is_empty());
    resume
}

/// Calls forward the unboxed receiver and existing arguments. Only apply
/// accepts a nullish argument list as the empty list.
#[test]
fn sources() {
    let mut meter = Budget::new(&Policy::default());
    let heap = ready(bootstrap::initialize(&Local, &mut meter)).unwrap();
    let target = heap.intrinsic(Intrinsic::Object).unwrap();
    let receiver = Value::Number(-0.0);
    let mut begin = |method, args: &[Value]| {
        forward::begin(
            &Local,
            &mut meter,
            &heap,
            method,
            Call {
                receiver: Value::Object(target),
                new_target: None,
                args,
            },
        )
        .unwrap()
    };
    let CallStep::Forward {
        callee,
        receiver: actual,
        args: Source::Skip(1),
        new_target: None,
        ..
    } = begin(FunctionMethod::Call, &[receiver, Value::Null])
    else {
        panic!("expected call");
    };
    assert!(actual.same_value(receiver));
    assert_eq!(callee, target);
    for list in [Value::Null, Value::Undefined] {
        let CallStep::Forward {
            args: Source::Values(args),
            ..
        } = begin(FunctionMethod::Apply, &[receiver, list])
        else {
            panic!("expected empty list");
        };
        assert!(args.as_ref().is_empty());
    }
    let list = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    assert!(
        matches!(begin(FunctionMethod::Apply, &[receiver,Value::Object(list)]),
        CallStep::Forward {args: Source::ArrayLike(id), ..} if id == list)
    );
    assert_eq!(
        done(begin(FunctionMethod::Apply, &[receiver, receiver])),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Length getters can return objects that require a number-hint primitive
/// conversion. Read each index afterwards, including holes and later mutations.
#[test]
fn observable_order() {
    let mut meter = Budget::new(&Policy::default());
    let mut heap = ready(bootstrap::initialize(&Local, &mut meter)).unwrap();
    ready(heap.reserve(&Local, &mut meter, 16, 32)).unwrap();
    let parent = heap
        .create_object(&Local, &mut meter, ObjectKind::Ordinary, None)
        .unwrap();
    let list = heap
        .create_object(&Local, &mut meter, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let object = heap
        .create_object(&Local, &mut meter, ObjectKind::Ordinary, None)
        .unwrap();
    let callee = heap.intrinsic(Intrinsic::Object).unwrap();
    let accessor = Descriptor {
        configurable: true,
        enumerable: true,
        kind: Kind::Accessor {
            get: Some(callee),
            set: None,
        },
    };
    for (name, target, descriptor) in [
        ("length", parent, accessor),
        ("0", parent, accessor),
        ("valueOf", object, Descriptor::data(Value::Object(callee))),
    ] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut meter, name).unwrap());
        assert!(
            heap.define(&Local, &mut meter, target, key, descriptor.into())
                .unwrap()
        );
    }
    let step = ready(forward::length(&Local, &mut meter, &mut heap, list)).unwrap();
    let resume = getter(step, callee, list);
    let step = ready(forward::resume(
        &Local,
        &mut meter,
        &mut heap,
        &mut [],
        resume,
        Ok(Value::Object(object)),
    ))
    .unwrap();
    let resume = getter(step, callee, object);
    let step = ready(forward::resume(
        &Local,
        &mut meter,
        &mut heap,
        &mut [],
        resume,
        Ok(Value::Number(3.5)),
    ))
    .unwrap();
    assert_eq!(done(step), BuiltinStep::Return(Value::Number(3.0)));

    let mut window = [Value::Null; 3];
    let step = ready(forward::fill(
        &Local,
        &mut meter,
        &mut heap,
        list,
        &mut window,
    ))
    .unwrap();
    let resume = getter(step, callee, list);
    let key = PropertyKey::String(heap.intern_str(&Local, &mut meter, "2").unwrap());
    let changed = Value::Object(object);
    assert!(
        heap.define(
            &Local,
            &mut meter,
            list,
            key,
            Descriptor::data(changed).into()
        )
        .unwrap()
    );
    let step = ready(forward::resume(
        &Local,
        &mut meter,
        &mut heap,
        &mut window,
        resume,
        Err(changed),
    ))
    .unwrap();
    assert_eq!(done(step), BuiltinStep::Throw(changed));
    assert_eq!(window, [Value::Null; 3]);
    assert!(matches!(
        ready(forward::resume(
            &Local,
            &mut meter,
            &mut heap,
            &mut [],
            resume,
            Ok(changed)
        )),
        Err(Fault::Capacity)
    ));
    let step = ready(forward::resume(
        &Local,
        &mut meter,
        &mut heap,
        &mut window,
        resume,
        Ok(Value::Number(42.0)),
    ))
    .unwrap();
    assert_eq!(done(step), BuiltinStep::Return(Value::Undefined));
    assert_eq!(window, [Value::Number(42.0), Value::Undefined, changed]);

    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        ready(forward::resume(
            &Local,
            &mut limited,
            &mut heap,
            &mut window,
            resume,
            Err(changed)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
