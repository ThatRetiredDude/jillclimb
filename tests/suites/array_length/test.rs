#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_array_length::{Resume, Step, begin, resume};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

// Neither a return nor a throw can spend another payer's fuel or
// consume a reply in a different heap with the same numeric ids.
fn reject_substitutions(heap: &mut Heap<Local>, budget: &mut Budget, next: Resume) {
    let mut peer = ready(heap.duplicate(&Local, budget)).unwrap();
    let mut other = Budget::new(&Policy::default());
    let fuel = budget.used(Resource::Fuel);
    for result in [Ok(Value::Number(2.0)), Err(Value::Null)] {
        let wrong = ready(resume(&Local, budget, &mut peer, next, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel);
        let wrong = ready(resume(&Local, &mut other, heap, next, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        assert_eq!(other.used(Resource::Fuel), 0);
    }
}

/// An inherited getter sees the original object. A returned object
/// receives the number hint and its primitive result undergoes `ToLength`.
#[test]
fn length_getter_and_primitive_hook() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 16;
    ready(heap.reserve(&Local, &mut budget, slots, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let symbol = heap
        .create_well_known(&Local, &mut budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let hook = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::IsArray)),
            None,
        )
        .unwrap();
    let key = heap.intern_str(&Local, &mut budget, "length").unwrap();
    let desc = Descriptor {
        configurable: true,
        enumerable: true,
        kind: Kind::Accessor {
            get: Some(hook),
            set: None,
        },
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::String(key),
            desc.into()
        )
        .unwrap()
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::Symbol(symbol),
            Descriptor::data(Value::Object(hook)).into()
        )
        .unwrap()
    );
    let getter = ready(begin(&Local, &mut budget, &mut heap, object)).unwrap();
    let Step::Invoke(CallStep::Call {
        callee,
        receiver,
        args,
        resume: next,
    }) = getter
    else {
        panic!("missing getter")
    };
    assert_eq!(callee, hook);
    assert_eq!(receiver, Value::Object(object));
    assert!(args.as_ref().is_empty());
    reject_substitutions(&mut heap, &mut budget, next);
    let call = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Ok(Value::Object(parent)),
    ))
    .unwrap();
    let Step::Invoke(CallStep::Call {
        callee,
        receiver,
        args,
        resume: next,
    }) = call
    else {
        panic!("missing conversion")
    };
    assert_eq!(callee, hook);
    assert_eq!(receiver, Value::Object(parent));
    let [Value::String(text)] = args.as_ref() else {
        panic!("missing hint")
    };
    assert_eq!(heap.string(*text).unwrap(), b"number".map(u16::from));
    reject_substitutions(&mut heap, &mut budget, next);
    let value = Value::String(heap.intern_str(&Local, &mut budget, "3.999").unwrap());
    let length = ready(resume(&Local, &mut budget, &mut heap, next, Ok(value))).unwrap();
    assert!(matches!(length,Step::Length(n) if n.get()==3));
}

/// Numeric conversion clamps infinities and rejects symbols. An
/// array's virtual length needs no interned property name or allocation.
#[test]
fn data_and_virtual_lengths() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 8, 6)).unwrap();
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
    assert!(
        matches!(ready(begin(&Local,&mut budget,&mut heap,array)),Ok(Step::Length(n)) if n.get()==7)
    );
    assert!(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .is_none()
    );
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    for (value, expected) in [
        (Value::Number(f64::INFINITY), Some(Length::MAX)),
        (Value::Symbol(symbol), None),
    ] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                object,
                key,
                Descriptor::data(value).into()
            )
            .unwrap()
        );
        match ready(begin(&Local, &mut budget, &mut heap, object)).unwrap() {
            Step::Length(length) => assert_eq!(Some(length), expected),
            Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))) => {
                assert!(expected.is_none())
            }
            step @ Step::Invoke(_) => panic!("unexpected length step {step:?}"),
        }
    }
}
