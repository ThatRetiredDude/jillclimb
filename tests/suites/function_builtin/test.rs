#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_function_builtin::{Bind, BoundCall, bind, resume_bind};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn invocation(target: ObjectId, args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Object(target),
        args,
        new_target: None,
    }
}

fn result(step: CallStep<Bind>) -> ObjectId {
    let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
        panic!("unexpected bind result {step:?}");
    };
    id
}

fn field(heap: &Heap<Local>, budget: &mut Budget, id: ObjectId, name: &str) -> Value {
    let key = PropertyKey::String(
        heap.find(&Local, budget, &name.encode_utf16().collect::<Vec<_>>())
            .unwrap()
            .unwrap(),
    );
    let d = heap.own(&Local, budget, id, key).unwrap().unwrap();
    assert!(d.configurable && !d.enumerable);
    let Kind::Data {
        value,
        writable: false,
    } = d.kind
    else {
        panic!("wrong field attributes");
    };
    value
}

/// Bound arguments precede call arguments in inner-to-outer order. The
/// innermost receiver wins. Construction rewrites only a matching new target.
#[test]
fn nested_bindings() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let ctor = heap.intrinsic(Intrinsic::Date).unwrap();
    let alt = heap.intrinsic(Intrinsic::Object).unwrap();
    let args = [
        Value::Number(-0.0),
        Value::Number(1970.0),
        Value::Number(1.0),
    ];
    let first = result(
        ready(bind(
            &Local,
            &mut budget,
            &mut heap,
            invocation(ctor, &args),
        ))
        .unwrap(),
    );
    let outer = result(
        ready(bind(
            &Local,
            &mut budget,
            &mut heap,
            invocation(first, &[Value::Null, Value::Number(2.0)]),
        ))
        .unwrap(),
    );
    let Value::String(name) = field(&heap, &mut budget, outer, "name") else {
        panic!("missing name");
    };
    assert_eq!(
        heap.string(name).unwrap(),
        b"bound bound Date".map(u16::from)
    );
    assert_eq!(
        field(&heap, &mut budget, outer, "length"),
        Value::Number(4.0)
    );
    let prototype = heap
        .find(&Local, &mut budget, &b"prototype".map(u16::from))
        .unwrap()
        .unwrap();
    assert!(
        heap.own(&Local, &mut budget, outer, PropertyKey::String(prototype))
            .unwrap()
            .is_none()
    );
    for (new_target, expected) in [
        (None, None),
        (Some(outer), Some(ctor)),
        (Some(first), Some(ctor)),
        (Some(alt), Some(alt)),
    ] {
        let plan = BoundCall::new(&Local, &mut budget, &heap, outer, new_target, 1).unwrap();
        assert_eq!(plan.callee(), ctor);
        assert_eq!(plan.new_target(), expected);
        assert!(plan.receiver().same_value(if expected.is_some() {
            Value::Undefined
        } else {
            args[0]
        }));
        assert_eq!(plan.count(), 4);
        let mut window = [Value::Null; 4];
        plan.fill(&mut budget, &mut window, &[Value::Number(3.0)])
            .unwrap();
        assert_eq!(
            window,
            [args[1], args[2], Value::Number(2.0), Value::Number(3.0)]
        );
    }
    assert!(matches!(
        BoundCall::new(&Local, &mut budget, &heap, outer, None, usize::MAX),
        Err(Fault::Overflow)
    ));
}

/// The target's prototype is captured before reading its own length.
/// Name lookup sees the new chain and preserves lone surrogates.
#[test]
fn getter_order() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 24)).unwrap();
    let base = heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    let other = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let target = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            Some(base),
        )
        .unwrap();
    let callee = heap.intrinsic(Intrinsic::Object).unwrap();
    let descriptor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(callee),
            set: None,
        },
    };
    for (object, field) in [(target, "length"), (other, "name")] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, field).unwrap());
        assert!(
            heap.define(&Local, &mut budget, object, key, descriptor.into())
                .unwrap()
        );
    }
    let args = [Value::Boolean(true), Value::Null];
    let call = invocation(target, &args);
    let getter = |step| {
        let CallStep::Call {
            callee: actual,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected getter");
        };
        assert_eq!(actual, callee);
        assert_eq!(receiver, Value::Object(target));
        assert!(args.as_ref().is_empty());
        resume
    };
    let length = getter(ready(bind(&Local, &mut budget, &mut heap, call)).unwrap());
    assert!(
        heap.set_prototype(&Local, &mut budget, target, Some(other))
            .unwrap()
    );
    // A second payer cannot issue or resume a binding getter, even on
    // the issuing heap. Refusal leaves the original continuation live.
    let mut foreign = Budget::new(&Policy::default());
    let read = jillclimb_function_builtin::ReadMetadata::new(&mut heap, target).unwrap();
    assert!(matches!(
        ready(read.advance(&Local, &mut foreign, &mut heap, Value::Undefined)),
        Err(Fault::InvalidState)
    ));
    let start = ready(bind(&Local, &mut foreign, &mut heap, call));
    assert!(matches!(start, Err(Fault::InvalidState)), "{start:?}");
    for input in [Ok(Value::Number(4.75)), Err(Value::Null)] {
        assert!(matches!(
            ready(resume_bind(
                &Local,
                &mut foreign,
                &mut heap,
                &args[1..],
                length,
                input
            )),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(foreign.used(Resource::Fuel), 0);
    // Direct capture must not exhaust a foreign meter checking arguments.
    let mut limited = Policy::default();
    limited.set(Resource::Fuel, Limit::Finite(1));
    let mut foreign = Budget::new(&limited);
    assert_eq!(
        heap.create_bound_function(&Local, &mut foreign, target, None, args[0], &args[1..]),
        Err(Fault::InvalidState)
    );
    assert_eq!(foreign.used(Resource::Fuel), 0);
    let name = getter(
        ready(resume_bind(
            &Local,
            &mut budget,
            &mut heap,
            &args[1..],
            length,
            Ok(Value::Number(4.75)),
        ))
        .unwrap(),
    );
    // A getter result belongs to its issuing heap even when the peer has
    // a different callable at the same slot. Both outcomes must be rejected.
    let mut peer_budget = Budget::new(&Policy::default());
    let mut peer = ready(jillclimb_bootstrap::initialize(&Local, &mut peer_budget)).unwrap();
    ready(peer.reserve(&Local, &mut peer_budget, 2, 0)).unwrap();
    peer.create_object(&Local, &mut peer_budget, ObjectKind::Ordinary, None)
        .unwrap();
    let other_kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Apply));
    assert_eq!(
        peer.create_object(&Local, &mut peer_budget, other_kind, Some(base))
            .unwrap(),
        target
    );
    let fuel = peer_budget.used(Resource::Fuel);
    let storage = peer_budget.used(Resource::MemoryBytes);
    let slots = peer.slot_count().unwrap();
    for outcome in [Ok(Value::Undefined), Err(Value::Null)] {
        let reply = ready(resume_bind(
            &Local,
            &mut peer_budget,
            &mut peer,
            &args[1..],
            name,
            outcome,
        ));
        assert!(matches!(reply, Err(Fault::InvalidState)));
        assert_eq!(peer_budget.used(Resource::Fuel), fuel);
        assert_eq!(peer_budget.used(Resource::MemoryBytes), storage);
        assert_eq!(peer.slot_count().unwrap(), slots);
    }
    // Reject a truncated tail or a repeated receiver before any charge.
    let fuel = budget.used(Resource::Fuel);
    let slots = heap.slot_count().unwrap();
    for tail in [&args[..0], &args[..]] {
        assert!(matches!(
            ready(resume_bind(
                &Local,
                &mut budget,
                &mut heap,
                tail,
                name,
                Ok(Value::Undefined)
            )),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(heap.slot_count().unwrap(), slots);
    let thrown = Value::Object(other);
    assert!(
        matches!(ready(resume_bind(&Local,&mut budget,&mut heap,&args[1..],name,Err(thrown))).unwrap(),CallStep::Complete(BuiltinStep::Throw(v)) if v==thrown)
    );
    let tail = heap.intern(&Local, &mut budget, &[0xdfff]).unwrap();
    let bound = result(
        ready(resume_bind(
            &Local,
            &mut budget,
            &mut heap,
            &args[1..],
            name,
            Ok(Value::String(tail)),
        ))
        .unwrap(),
    );
    assert_eq!(heap.prototype(bound).unwrap(), Some(base));
    assert_eq!(heap.bound_argument(bound, 0).unwrap(), args[0]);
    assert_eq!(heap.bound_argument(bound, 1).unwrap(), args[1]);
    assert_eq!(
        field(&heap, &mut budget, bound, "length"),
        Value::Number(3.0)
    );
    let Value::String(name) = field(&heap, &mut budget, bound, "name") else {
        panic!("missing name");
    };
    assert_eq!(
        heap.string(name).unwrap(),
        [98, 111, 117, 110, 100, 32, 0xdfff]
    );
}

/// Inherited length is ignored. Only numbers contribute to length, and
/// positive infinity survives binding. Non-string names are never coerced.
#[test]
fn length_and_name() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 20, 32)).unwrap();
    let base = heap.intrinsic(Intrinsic::Date).unwrap();
    let target = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            Some(base),
        )
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "name").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            target,
            key,
            Descriptor::data(Value::Object(base)).into()
        )
        .unwrap()
    );
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    let args = [Value::Undefined, Value::Null];
    for (value, expected) in [
        (None, 0.0),
        (Some(Value::Object(base)), 0.0),
        (Some(Value::Number(f64::INFINITY)), f64::INFINITY),
        (Some(Value::Number(f64::NEG_INFINITY)), 0.0),
        (Some(Value::Number(f64::NAN)), 0.0),
        (Some(Value::Number(0.5)), 0.0),
        (Some(Value::Number(2.75)), 1.0),
    ] {
        if let Some(value) = value {
            ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    target,
                    key,
                    Descriptor::data(value).into()
                )
                .unwrap()
            );
        }
        let bound = result(
            ready(bind(
                &Local,
                &mut budget,
                &mut heap,
                invocation(target, &args),
            ))
            .unwrap(),
        );
        assert!(field(&heap, &mut budget, bound, "length").same_value(Value::Number(expected)));
        let Value::String(name) = field(&heap, &mut budget, bound, "name") else {
            panic!("missing name");
        };
        assert_eq!(heap.string(name).unwrap(), b"bound ".map(u16::from));
    }
}

/// Unwrapping deep chains is iterative and metered in both passes.
#[test]
fn bounded_dispatch() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 6001, 0)).unwrap();
    let first = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            None,
        )
        .unwrap();
    let mut outer = first;
    for i in 0..2000 {
        let value = Value::Number(f64::from(i));
        outer = heap
            .create_bound_function(&Local, &mut budget, outer, None, value, &[value])
            .unwrap();
    }
    let plan = BoundCall::new(&Local, &mut budget, &heap, outer, None, 0).unwrap();
    let mut values = vec![Value::Null; 2000];
    plan.fill(&mut budget, &mut values, &[]).unwrap();
    assert_eq!(plan.callee(), first);
    assert_eq!(plan.receiver(), Value::Number(0.0));
    for (value, i) in values.iter().zip(0..2000) {
        assert_eq!(*value, Value::Number(f64::from(i)));
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1999));
    assert!(matches!(
        BoundCall::new(&Local, &mut Budget::new(&policy), &heap, outer, None, 0),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(matches!(
        plan.fill(&mut Budget::new(&policy), &mut values, &[]),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Proxy binding resolves the prototype and the own length descriptor
/// before reading length or name. Absence must skip the length Get.
#[test]
fn intercepted_metadata() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let inner = heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Function,
        slots: Some(ProxySlots {
            target: inner,
            handler: inner,
        }),
    };
    let target = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let call = invocation(target, &[Value::Null, Value::Boolean(true)]);
    let parent = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let length = Value::String(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let name = Value::String(
        heap.find(&Local, &mut budget, &b"name".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let original = |heap: &Heap<Local>, step: CallStep<Bind>, intrinsic, args: &[Value]| {
        let CallStep::Call {
            callee,
            receiver,
            args: actual,
            resume,
        } = step
        else {
            panic!("missing internal call")
        };
        assert_eq!(callee, heap.intrinsic(intrinsic).unwrap());
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(actual.as_ref(), args);
        resume
    };
    for present in [false, true] {
        let step = ready(bind(&Local, &mut budget, &mut heap, call)).unwrap();
        let mut resume = |heap: &mut Heap<Local>, next, outcome| {
            ready(resume_bind(
                &Local,
                &mut budget,
                heap,
                &call.args[1..],
                next,
                outcome,
            ))
            .unwrap()
        };
        let next = original(
            &heap,
            step,
            Intrinsic::ReflectGetPrototypeOf,
            &[call.receiver],
        );
        let step = resume(&mut heap, next, Ok(Value::Object(parent)));
        let next = original(
            &heap,
            step,
            Intrinsic::ReflectGetOwnPropertyDescriptor,
            &[call.receiver, length],
        );
        let desc = if present {
            Value::Object(parent)
        } else {
            Value::Undefined
        };
        let mut step = resume(&mut heap, next, Ok(desc));
        if present {
            let next = original(
                &heap,
                step,
                Intrinsic::ReflectGet,
                &[call.receiver, length, call.receiver],
            );
            step = resume(&mut heap, next, Ok(Value::Number(5.8)));
        }
        let next = original(
            &heap,
            step,
            Intrinsic::ReflectGet,
            &[call.receiver, name, call.receiver],
        );
        let count = heap.slot_count().unwrap();
        let thrown = resume(&mut heap, next, Err(call.receiver));
        assert!(matches!(thrown,CallStep::Complete(BuiltinStep::Throw(id)) if id==call.receiver));
        assert_eq!(heap.slot_count().unwrap(), count);
        let step = resume(&mut heap, next, Ok(name));
        let bound = result(step);
        assert_eq!(heap.prototype(bound).unwrap(), Some(parent));
        assert_eq!(
            field(&heap, &mut budget, bound, "length"),
            Value::Number(if present { 4.0 } else { 0.0 })
        );
        let Value::String(id) = field(&heap, &mut budget, bound, "name") else {
            panic!("missing name")
        };
        assert_eq!(heap.string(id).unwrap(), b"bound name".map(u16::from));
    }
}

/// Copying metadata without a prefix preserves an inherited string name,
/// skips an inherited length and substitutes an empty name for other values.
#[test]
fn unprefixed_copy() {
    use jillclimb_function_builtin::{MetadataStep, ReadMetadata};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let parent = heap.intrinsic(Intrinsic::Date).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let target = heap
        .create_object(&Local, &mut budget, kind, Some(parent))
        .unwrap();
    for empty in [false, true] {
        if empty {
            ready(heap.reserve(&Local, &mut budget, 2, 4)).unwrap();
            let name = heap.intern_str(&Local, &mut budget, "name").unwrap();
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    target,
                    PropertyKey::String(name),
                    Descriptor::data(Value::Null).into()
                )
                .unwrap()
            );
        }
        let MetadataStep::Ready(fields) =
            ready(ReadMetadata::new(&mut heap, target).unwrap().advance(
                &Local,
                &mut budget,
                &mut heap,
                Value::Undefined,
            ))
            .unwrap()
        else {
            panic!("no getter is installed")
        };
        let copy = ready(fields.copy(kind, None)).unwrap();
        assert!(field(&heap, &mut budget, copy, "length").same_value(Value::Number(0.0)));
        let Value::String(name) = field(&heap, &mut budget, copy, "name") else {
            panic!("missing copied name")
        };
        let expected = if empty { "" } else { "Date" };
        assert!(
            expected
                .encode_utf16()
                .eq(heap.string(name).unwrap().iter().copied())
        );
    }
}

/// A rolled-back target cannot leave a detached reader for a reused slot.
/// A failed copy also leaves the destination untouched and readable.
#[test]
fn metadata_publication() {
    use jillclimb_function_builtin::{MetadataStep, ReadMetadata};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let slots = heap.slot_count().unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    {
        let mut batch = heap.batch();
        let unpublished = batch
            .create_object(&Local, &mut budget, kind, None)
            .unwrap();
        assert!(matches!(
            ReadMetadata::new(&mut batch, unpublished),
            Err(Fault::InvalidState)
        ));
    }
    let target = heap.intrinsic(Intrinsic::Object).unwrap();
    let read = ReadMetadata::new(&mut heap, target).unwrap();
    let MetadataStep::Ready(fields) =
        ready(read.advance(&Local, &mut budget, &mut heap, Value::Undefined)).unwrap()
    else {
        panic!("expected ordinary metadata")
    };
    assert!(matches!(
        ready(fields.copy(ObjectKind::Ordinary, None)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), slots);
    let ordinary = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(matches!(
        ReadMetadata::new(&mut heap, ordinary),
        Err(Fault::InvalidState)
    ));
}
