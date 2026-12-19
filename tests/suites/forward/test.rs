#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_forward::{Method, Resume};
use jillclimb_heap::{ObjectKind, ProxyKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
    let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut meter)).unwrap();
    let target = heap.intrinsic(Intrinsic::Object).unwrap();
    let receiver = Value::Number(-0.0);
    let mut begin = |method, args: &[Value]| {
        jillclimb_forward::begin(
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
    } = begin(Method::Call, &[receiver, Value::Null])
    else {
        panic!("expected call");
    };
    assert!(actual.same_value(receiver));
    assert_eq!(callee, target);
    for list in [Value::Null, Value::Undefined] {
        let CallStep::Forward {
            args: Source::Values(args),
            ..
        } = begin(Method::Apply, &[receiver, list])
        else {
            panic!("expected empty list");
        };
        assert!(args.as_ref().is_empty());
    }
    let list = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    assert!(
        matches!(begin(Method::Apply, &[receiver,Value::Object(list)]),
        CallStep::Forward {args: Source::ArrayLike(id), ..} if id == list)
    );
    assert_eq!(
        done(begin(Method::Apply, &[receiver, receiver])),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Read indices in order, including inherited getters, holes and later mutations.
#[test]
fn observable_order() {
    const FUEL: usize = 4096;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(FUEL));
    let mut meter = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(
        &Local,
        meter.host_setup().budget(),
    ))
    .unwrap();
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
    let key = PropertyKey::String(heap.intern_str(&Local, &mut meter, "0").unwrap());
    assert!(
        heap.define(&Local, &mut meter, parent, key, accessor.into())
            .unwrap()
    );

    let mut window = [Value::Null; 3];
    let step = ready(jillclimb_forward::fill(
        &Local,
        &mut meter,
        &mut heap,
        list,
        &mut window,
    ))
    .unwrap();
    let mut peer = ready(heap.duplicate(&Local, meter.host_setup().budget())).unwrap();
    let resume = getter(step, callee, list);
    let key = PropertyKey::String(heap.intern_str(&Local, &mut meter, "2").unwrap());
    // Both stores have the same numeric list id and payer, but only the
    // issuing list can consume the getter before writing any arguments.
    let fuel = meter.used(Resource::Fuel);
    for result in [Ok(Value::Number(42.0)), Err(Value::Object(object))] {
        let wrong = ready(jillclimb_forward::resume(
            &Local,
            &mut meter,
            &mut peer,
            &mut window,
            resume,
            result,
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        assert_eq!(window, [Value::Null; 3]);
        assert_eq!(meter.used(Resource::Fuel), fuel);
    }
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
    let step = ready(jillclimb_forward::resume(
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
        ready(jillclimb_forward::resume(
            &Local,
            &mut meter,
            &mut heap,
            &mut [],
            resume,
            Ok(changed)
        )),
        Err(Fault::Capacity)
    ));
    let step = ready(jillclimb_forward::resume(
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

    let mut other = Budget::new(&policy);
    assert!(matches!(
        ready(jillclimb_forward::resume(
            &Local,
            &mut other,
            &mut heap,
            &mut window,
            resume,
            Err(changed)
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), 0);
    let remaining = FUEL - meter.used(Resource::Fuel);
    meter.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(jillclimb_forward::resume(
            &Local,
            &mut meter,
            &mut heap,
            &mut window,
            resume,
            Err(changed)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Missing elements beyond a proxy in the prototype chain still request
/// an internal read. A new own element added by that call takes precedence.
#[test]
fn inherited_proxy() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 4, 1)).unwrap();
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(jillclimb_heap::ProxySlots {
            target: handler,
            handler,
        }),
    };
    let parent = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let list = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let mut window = [Value::Null; 2];
    let step = ready(jillclimb_forward::fill(
        &Local,
        &mut budget,
        &mut heap,
        list,
        &mut window,
    ))
    .unwrap();
    let CallStep::Call {
        callee,
        args,
        resume,
        ..
    } = step
    else {
        panic!("missing intercepted element")
    };
    let [owner, Value::String(name), receiver] = args.as_ref() else {
        panic!("wrong Get arguments")
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
    assert_eq!(*owner, Value::Object(parent));
    assert_eq!(*receiver, Value::Object(list));
    assert_eq!(heap.string(*name).unwrap(), b"0".map(u16::from));
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "1").unwrap());
    let value = Value::Object(list);
    assert!(
        heap.define(
            &Local,
            &mut budget,
            list,
            key,
            Descriptor::data(value).into()
        )
        .unwrap()
    );
    let step = ready(jillclimb_forward::resume(
        &Local,
        &mut budget,
        &mut heap,
        &mut window,
        resume,
        Ok(Value::Number(1.0)),
    ))
    .unwrap();
    assert_eq!(done(step), BuiltinStep::Return(Value::Undefined));
    assert_eq!(window, [Value::Number(1.0), value]);
}
