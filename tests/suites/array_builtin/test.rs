#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access::{Get, indexed};
use jillclimb_array_builtin::{Resume, begin, resume};
use jillclimb_bootstrap::initialize;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("pending call {step:?}")
    };
    result
}

fn run(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    method: ArrayMethod,
    receiver: Value,
    args: &[Value],
) -> BuiltinStep {
    complete(
        ready(begin(
            &Local,
            budget,
            heap,
            method,
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
        .unwrap(),
    )
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("unexpected {step:?}")
    };
    id
}

/// Only a sole primitive Number specifies a sparse length. Array.of
/// always creates dense properties, even for the same Number.
#[test]
fn construct() {
    use ArrayMethod::{Constructor, IsArray, Of, Species};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let ctor = Value::Object(heap.intrinsic(Intrinsic::Array).unwrap());
    for n in [f64::INFINITY, f64::NAN, 2.5, -1.0, 4_294_967_296.0] {
        assert_eq!(
            run(
                &mut heap,
                &mut budget,
                Constructor,
                ctor,
                &[Value::Number(n)]
            ),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
    for (n, length) in [(-0.0, 0), (4_294_967_295.0, u32::MAX)] {
        let array = object(run(
            &mut heap,
            &mut budget,
            Constructor,
            ctor,
            &[Value::Number(n)],
        ));
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length,
                writable: true
            }
        );
        assert_eq!(indexed(&Local, &mut budget, &heap, array, 0).unwrap(), None);
    }
    for (method, value) in [(Constructor, Value::Null), (Of, Value::Number(7.0))] {
        let array = object(run(&mut heap, &mut budget, method, ctor, &[value]));
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length: 1,
                writable: true
            }
        );
        assert_eq!(
            indexed(&Local, &mut budget, &heap, array, 0).unwrap(),
            Some(Get::Value(value))
        );
        assert_eq!(
            run(
                &mut heap,
                &mut budget,
                IsArray,
                ctor,
                &[Value::Object(array)]
            ),
            BuiltinStep::Return(Value::Boolean(true))
        );
    }
    assert_eq!(
        run(&mut heap, &mut budget, Species, Value::Null, &[]),
        BuiltinStep::Return(Value::Null)
    );
    assert_eq!(
        run(&mut heap, &mut budget, IsArray, ctor, &[ctor]),
        BuiltinStep::Return(Value::Boolean(false))
    );
}

/// Reading the derived prototype cannot turn a length constructor
/// into an element constructor or replace its only element.
#[test]
fn constructor_keeps_single_input() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 6, 0)).unwrap();
    let function = heap.intrinsic(Intrinsic::Array).unwrap();
    let prototype = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let target = heap
        .create_bound_function(
            &Local,
            &mut budget,
            function,
            Some(parent),
            Value::Null,
            &[],
        )
        .unwrap();
    let name = heap
        .find(&Local, &mut budget, &b"prototype".map(u16::from))
        .unwrap()
        .unwrap();
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(function),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::String(name),
            getter.into()
        )
        .unwrap()
    );
    for (input, other, length, first) in [
        (Value::Number(3.0), Value::Null, 3, None),
        (
            Value::Null,
            Value::Number(3.0),
            1,
            Some(Get::Value(Value::Null)),
        ),
    ] {
        let call = Call {
            receiver: Value::Undefined,
            args: &[input],
            new_target: Some(target),
        };
        let CallStep::Call { resume: next, .. } = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            ArrayMethod::Constructor,
            call,
        ))
        .unwrap() else {
            panic!("expected prototype getter")
        };
        let step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            &[other],
            Ok(Value::Object(prototype)),
        ))
        .unwrap();
        let array = object(complete(step));
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length,
                writable: true
            }
        );
        assert_eq!(
            indexed(&Local, &mut budget, &heap, array, 0).unwrap(),
            first
        );
    }
}

/// Searches distinguish absence from undefined, skip NaN only under
/// strict equality, and use the specified boundaries for negative indices.
#[test]
fn searches() {
    use ArrayMethod::{At, Includes, IndexOf, LastIndexOf};
    use Value::{Boolean as B, Number as N, Undefined as U};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let nan = N(f64::NAN);
    let array = object(run(
        &mut heap,
        &mut budget,
        ArrayMethod::Of,
        U,
        &[N(0.0), U, nan, N(-0.0)],
    ));
    let index = heap.find_index(&Local, &mut budget, 1).unwrap().unwrap();
    assert!(
        heap.delete(&Local, &mut budget, array, PropertyKey::String(index))
            .unwrap()
    );
    for (method, args, expected) in [
        (Includes, vec![U], B(true)),
        (IndexOf, vec![U], N(-1.0)),
        (LastIndexOf, vec![U], N(-1.0)),
        (Includes, vec![nan], B(true)),
        (IndexOf, vec![nan], N(-1.0)),
        (At, vec![N(-1.75)], N(-0.0)),
        (At, vec![N(f64::INFINITY)], U),
        (IndexOf, vec![N(-0.0), N(f64::NEG_INFINITY)], N(0.0)),
        (LastIndexOf, vec![N(0.0)], N(3.0)),
        (LastIndexOf, vec![N(0.0), U], N(0.0)),
        (IndexOf, vec![N(0.0), N(-3.0)], N(3.0)),
        (LastIndexOf, vec![N(0.0), N(-5.0)], N(-1.0)),
    ] {
        let BuiltinStep::Return(value) =
            run(&mut heap, &mut budget, method, Value::Object(array), &args)
        else {
            panic!()
        };
        assert!(
            value.same_value(expected),
            "{method:?}: {args:?} -> {value:?}"
        );
    }
    let symbol = Value::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let empty = Value::Object(object(run(&mut heap, &mut budget, ArrayMethod::Of, U, &[])));
    assert_eq!(
        run(&mut heap, &mut budget, Includes, empty, &[U, symbol]),
        BuiltinStep::Return(B(false))
    );
    assert_eq!(
        run(&mut heap, &mut budget, At, empty, &[symbol]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Conversion follows the length getter. Indexed getters run on the
/// original receiver, and later reads see newly added properties.
#[test]
fn effects() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 16)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let from = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let hook = heap.intrinsic(Intrinsic::Object).unwrap();
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(hook),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    let length = PropertyKey::String(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let zero = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
    let primitive = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    for key in [length, zero] {
        assert!(
            heap.define(&Local, &mut budget, object, key, getter.into())
                .unwrap()
        );
    }
    assert!(
        heap.define(
            &Local,
            &mut budget,
            from,
            primitive,
            Descriptor::data(Value::Object(hook)).into()
        )
        .unwrap()
    );
    let args = [Value::Boolean(true), Value::Object(from)];
    let call = Call {
        receiver: Value::Object(object),
        args: &args,
        new_target: None,
    };
    let mut step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        ArrayMethod::IndexOf,
        call,
    ))
    .unwrap();
    for (expected, result) in [
        (object, Value::Number(2.0)),
        (from, Value::Number(0.0)),
        (object, Value::Null),
    ] {
        let CallStep::Call {
            callee,
            receiver,
            resume: next,
            ..
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, hook);
        assert_eq!(receiver, Value::Object(expected));
        if result == Value::Null {
            let one = PropertyKey::String(heap.intern_index(&Local, &mut budget, 1).unwrap());
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    object,
                    one,
                    Descriptor::data(args[0]).into()
                )
                .unwrap()
            );
            assert_eq!(
                complete(
                    ready(resume(
                        &Local,
                        &mut budget,
                        &mut heap,
                        next,
                        call.args,
                        Err(Value::Null)
                    ))
                    .unwrap()
                ),
                BuiltinStep::Throw(Value::Null)
            );
        }
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            // No argument on the reply can replace the saved needle.
            &[Value::Null, Value::Object(from)],
            Ok(result),
        ))
        .unwrap();
    }
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(1.0)));
}

/// Searching a huge sparse range consumes fuel and never installs
/// interned names for absent properties.
#[test]
fn sparse_search_is_metered() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1000));
    let mut budget = Budget::new(&policy);
    let mut setup = budget.host_setup();
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, setup.budget(), 1, 0)).unwrap();
    let array = heap
        .create_object(
            &Local,
            setup.budget(),
            ObjectKind::Array {
                length: u32::MAX,
                writable: true,
            },
            None,
        )
        .unwrap();
    drop(setup);
    let call = Call {
        receiver: Value::Object(array),
        args: &[Value::Null],
        new_target: None,
    };
    assert!(matches!(
        ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            ArrayMethod::IndexOf,
            call
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    let mut inspection = Budget::new(&Policy::default());
    assert!(
        heap.find_index(&Local, &mut inspection, 123)
            .unwrap()
            .is_none()
    );
    assert_eq!(heap.slot_count().unwrap(), 1);
}

/// Unobserved primitive receivers stay virtual even for a nonempty
/// sparse scan. Repetition cannot exhaust storage with private boxes.
#[test]
fn primitive_searches_release_private_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 4)).unwrap();
        let text = Value::String(heap.intern_str(&Local, &mut budget, "ABCD").unwrap());
        let before = heap.slot_count().unwrap();
        for value in [text, Value::Number(42.0)] {
            for _ in 0..8 {
                for method in [
                    ArrayMethod::At,
                    ArrayMethod::Includes,
                    ArrayMethod::IndexOf,
                    ArrayMethod::LastIndexOf,
                ] {
                    let result = run(&mut heap, &mut budget, method, value, &[]);
                    assert!(matches!(result, BuiltinStep::Return(_)));
                }
                assert_eq!(heap.slot_count().unwrap(), before);
            }
        }
    }
}

/// A length getter cannot replace the fill value or redirect its same-index receiver.
#[test]
fn fill_resumes_on_the_issuing_heap() {
    let args = [Value::Boolean(true)];
    let pending = |policy: &Policy| {
        let mut payer = Budget::new(policy);
        let mut setup = payer.host_setup();
        let budget = setup.budget();
        let mut heap = ready(initialize(&Local, budget)).unwrap();
        let id = length_getter(&mut heap, budget);
        let call = Call {
            receiver: Value::Object(id),
            args: &args,
            new_target: None,
        };
        let CallStep::Call { resume, .. } =
            ready(begin(&Local, budget, &mut heap, ArrayMethod::Fill, call)).unwrap()
        else {
            panic!("expected length getter")
        };
        drop(setup);
        (heap, payer, id, call, resume)
    };
    let left = pending(&Policy::default());
    let mut right = pending(&Policy::default());
    let (_, _, original, _, foreign) = left;
    let (heap, budget, id, call, own) = &mut right;
    assert_eq!(*id, original);
    for result in [Ok(Value::Number(1.0)), Err(Value::Null)] {
        let spent = budget.used(Resource::Fuel);
        let live = budget.used(Resource::MemoryBytes);
        let step = ready(resume(&Local, budget, heap, foreign, call.args, result));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        assert_eq!(budget.used(Resource::Fuel), spent);
        assert_eq!(budget.used(Resource::MemoryBytes), live);
    }
    // A matching receiver cannot spend another heap's fuel, even on throw.
    let mut peer = Budget::new(&Policy::default());
    let step = ready(begin(&Local, &mut peer, heap, ArrayMethod::Fill, *call));
    assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    for result in [Ok(Value::Number(1.0)), Err(Value::Null)] {
        let step = ready(resume(&Local, &mut peer, heap, *own, call.args, result));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    }
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(peer.used(Resource::MemoryBytes), 0);
    // The issuing meter still reports exhaustion before the first write.
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let (mut heap, mut empty, id, call, next) = pending(&policy);
    let step = ready(resume(
        &Local,
        &mut empty,
        &mut heap,
        next,
        call.args,
        Ok(Value::Number(1.0)),
    ));
    assert!(
        matches!(step, Err(Fault::Exhausted(Resource::Fuel))),
        "{step:?}"
    );
    assert_eq!(indexed(&Local, &mut peer, &heap, id, 0).unwrap(), None);
    for (mut heap, mut budget, id, call, next) in [left, right] {
        assert_eq!(indexed(&Local, &mut budget, &heap, id, 0).unwrap(), None);
        let step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            &[Value::Null],
            Ok(Value::Number(1.0)),
        ))
        .unwrap();
        assert_eq!(complete(step), BuiltinStep::Return(call.receiver));
        assert_eq!(
            indexed(&Local, &mut budget, &heap, id, 0).unwrap(),
            Some(Get::Value(args[0]))
        );
    }
}

fn length_getter(heap: &mut Heap<Local>, budget: &mut Budget) -> ObjectId {
    ready(heap.reserve(&Local, budget, 2, 0)).unwrap();
    let id = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    let length = heap
        .find(&Local, budget, &b"length".map(u16::from))
        .unwrap()
        .unwrap();
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(heap.intrinsic(Intrinsic::Object).unwrap()),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(
            &Local,
            budget,
            id,
            PropertyKey::String(length),
            getter.into()
        )
        .unwrap()
    );
    id
}

/// The caller may supply the variadic insertion tail again, but not
/// replace the checked start or deletion count during a length getter.
#[test]
fn splice_keeps_original_bounds() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let id = length_getter(&mut heap, &mut budget);
    let inserted = Value::Number(9.0);
    let args = [Value::Number(0.0), Value::Number(2.0), inserted];
    let call = Call {
        receiver: Value::Object(id),
        args: &args,
        new_target: None,
    };
    let CallStep::Call { resume: next, .. } = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        ArrayMethod::ToSpliced,
        call,
    ))
    .unwrap() else {
        panic!("expected length getter")
    };
    let result = Ok(Value::Number(2.0));
    let fuel = budget.used(Resource::Fuel);
    for wrong in [&args[..2], &[Value::Null; 4][..]] {
        assert!(matches!(
            ready(resume(&Local, &mut budget, &mut heap, next, wrong, result)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let swapped = [args[1], args[0], inserted];
    let step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        &swapped,
        result,
    ))
    .unwrap();
    let array = object(complete(step));
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 1,
            writable: true
        }
    );
    assert_eq!(
        indexed(&Local, &mut budget, &heap, array, 0).unwrap(),
        Some(Get::Value(inserted))
    );
}
